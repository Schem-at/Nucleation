//! Single-source self-describing `OpRegistry` powering:
//! - Progressive `catalog` discovery (`domains`, `search`, `describe`, `sdk`)
//! - Auto-generated TypeScript `.d.ts` declarations (`nucleation://sdk/nuc.d.ts`)
//! - Direct `run`, atomic JSON `batch` (`$steps.<id>.<ptr>`), and QuickJS `exec`
//! - Both `--exposure compact` (with dynamic `enable_toolset`) and `--exposure flat` (`openai/mcpfs`)

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{json, Value};

use crate::protocol::ToolDef;
use crate::session::{
    compute_cell_delta, SessionManager, WorkspaceEvent, INLINE_PATCH_LIMIT,
};

/// Handler signature for a registered Nucleation operation.
pub type OpHandler =
    Arc<dyn Fn(&SessionManager, &str, &Value) -> Result<Value, String> + Send + Sync>;

/// Specification for one registered Nucleation operation.
#[derive(Clone)]
pub struct OpSpec {
    /// Dot-namespaced operation name, e.g. `"hdl.generate"`, `"hdl.place_tile"`, `"sim.step"`.
    pub name: &'static str,
    /// Domain prefix, e.g. `"hdl"`, `"sim"`, `"schematic"`, `"export"`, `"blockpedia"`.
    pub domain: &'static str,
    /// Concise 1-line description.
    pub summary: &'static str,
    /// Searchable tags for `catalog(action="search")`.
    pub tags: &'static [&'static str],
    /// Whether this operation mutates the workspace (pushes undo & emits event).
    pub mutates: bool,
    /// Whether this operation is potentially long-running (eligible for MCP Tasks).
    pub long_running: bool,
    /// JSON Schema for the `args` object (excluding `workspace`).
    pub args_schema: Value,
    /// Compact TypeScript signature snippet for `nucleation://sdk/{domain}.d.ts`.
    pub ts_sig: &'static str,
    /// Execution handler.
    pub handler: OpHandler,
}

/// Central registry of all Nucleation operations across every domain.
#[derive(Clone, Default)]
pub struct OpRegistry {
    ops: BTreeMap<String, OpSpec>,
    domain_docs: BTreeMap<String, String>,
}

impl OpRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_domain(&mut self, domain: impl Into<String>, description: impl Into<String>) {
        self.domain_docs.insert(domain.into(), description.into());
    }

    pub fn register(&mut self, spec: OpSpec) {
        self.ops.insert(spec.name.to_string(), spec);
    }

    pub fn get(&self, name: &str) -> Option<&OpSpec> {
        self.ops.get(name)
    }

    pub fn all_ops(&self) -> impl Iterator<Item = &OpSpec> {
        self.ops.values()
    }

    pub fn domains(&self) -> Value {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for op in self.ops.values() {
            *counts.entry(op.domain).or_insert(0) += 1;
        }
        let list: Vec<Value> = counts
            .into_iter()
            .map(|(dom, count)| {
                json!({
                    "domain": dom,
                    "ops": count,
                    "description": self.domain_docs.get(dom).cloned().unwrap_or_default(),
                    "sdkUri": format!("nucleation://sdk/{dom}.d.ts"),
                    "catalogUri": format!("nucleation://catalog/{dom}.json")
                })
            })
            .collect();
        json!({ "domains": list, "totalOps": self.ops.len() })
    }

    pub fn domain_catalog(&self, domain: &str) -> Option<Value> {
        let ops: Vec<Value> = self
            .ops
            .values()
            .filter(|o| o.domain == domain)
            .map(|o| {
                json!({
                    "name": o.name,
                    "summary": o.summary,
                    "mutates": o.mutates,
                    "longRunning": o.long_running,
                    "tags": o.tags,
                    "argsSchema": o.args_schema,
                    "ts": o.ts_sig
                })
            })
            .collect();
        if ops.is_empty() {
            return None;
        }
        Some(json!({
            "domain": domain,
            "description": self.domain_docs.get(domain).cloned().unwrap_or_default(),
            "ops": ops
        }))
    }

    /// Keyword/tag ranked search over all registered ops.
    pub fn search(&self, query: &str, domain_filter: Option<&str>, limit: usize) -> Value {
        let tokens: Vec<String> = query
            .to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|t| !t.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        let mut scored: Vec<(usize, &OpSpec)> = Vec::new();
        for op in self.ops.values() {
            if let Some(d) = domain_filter {
                if op.domain != d {
                    continue;
                }
            }
            if tokens.is_empty() {
                scored.push((1, op));
                continue;
            }
            let hay_name = op.name.to_ascii_lowercase();
            let hay_sum = op.summary.to_ascii_lowercase();
            let mut score = 0usize;
            for t in &tokens {
                if hay_name.contains(t) {
                    score += 5;
                }
                if op.tags.iter().any(|tag| tag.to_ascii_lowercase().contains(t)) {
                    score += 3;
                }
                if hay_sum.contains(t) {
                    score += 2;
                }
            }
            if score > 0 {
                scored.push((score, op));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(b.1.name)));
        let matches: Vec<Value> = scored
            .into_iter()
            .take(limit.max(1))
            .map(|(_, op)| {
                json!({
                    "name": op.name,
                    "domain": op.domain,
                    "summary": op.summary,
                    "mutates": op.mutates,
                    "ts": op.ts_sig
                })
            })
            .collect();
        json!({ "query": query, "count": matches.len(), "matches": matches })
    }

    /// Describe one or more ops with full JSON schemas and TS signatures.
    pub fn describe(&self, names: &[String]) -> Value {
        let mut found = Vec::new();
        let mut missing = Vec::new();
        for n in names {
            if let Some(op) = self.ops.get(n) {
                found.push(json!({
                    "name": op.name,
                    "domain": op.domain,
                    "summary": op.summary,
                    "mutates": op.mutates,
                    "longRunning": op.long_running,
                    "argsSchema": op.args_schema,
                    "ts": op.ts_sig
                }));
            } else {
                missing.push(n.clone());
            }
        }
        json!({ "ops": found, "missing": missing })
    }

    /// Generate TypeScript `.d.ts` declarations for Code Mode (`exec` against `nuc.*`).
    pub fn generate_dts(&self, domain_filter: Option<&str>) -> String {
        let mut by_domain: BTreeMap<&str, Vec<&OpSpec>> = BTreeMap::new();
        for op in self.ops.values() {
            if let Some(d) = domain_filter {
                if op.domain != d {
                    continue;
                }
            }
            by_domain.entry(op.domain).or_default().push(op);
        }
        let mut out = String::new();
        out.push_str("// Auto-generated Nucleation MCP Code Mode SDK declarations\n");
        out.push_str("type P3 = [number, number, number];\n");
        out.push_str("declare const nuc: {\n");
        for (dom, ops) in by_domain {
            out.push_str(&format!("  {dom}: {{\n"));
            for op in ops {
                let short = op.name.strip_prefix(&format!("{dom}.")).unwrap_or(op.name);
                out.push_str(&format!("    /** {} */\n", op.summary));
                out.push_str(&format!("    {short}{};\n", op.ts_sig));
            }
            out.push_str("  };\n");
        }
        out.push_str("};\n");
        out
    }

    /// Convert ops (all or selected domains) into first-class MCP `ToolDef`s
    /// for `--exposure flat` (`openai/mcpfs`) or dynamic `enable_toolset`.
    pub fn to_flat_tools(&self, domains: Option<&BTreeSet<String>>) -> Vec<ToolDef> {
        let mut out = Vec::new();
        for op in self.ops.values() {
            if let Some(set) = domains {
                if !set.contains(op.domain) {
                    continue;
                }
            }
            let flat_name = op.name.replace('.', "_");
            let mut schema = op.args_schema.clone();
            if let Some(obj) = schema.as_object_mut() {
                let props = obj
                    .entry("properties")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .unwrap();
                props.insert(
                    "workspace".into(),
                    json!({
                        "type": "string",
                        "description": "Target workspace id (default: \"default\")"
                    }),
                );
            }
            out.push(ToolDef {
                name: flat_name,
                description: format!("[{}] {}", op.name, op.summary),
                input_schema: schema,
                annotations: Some(json!({
                    "readOnlyHint": !op.mutates,
                    "openWorldHint": false
                })),
            });
        }
        out
    }

    /// Resolve a flat tool name (`hdl_place_tile`) back to its canonical dot name (`hdl.place_tile`).
    pub fn resolve_flat_name(&self, flat: &str) -> Option<&OpSpec> {
        if let Some(op) = self.ops.get(flat) {
            return Some(op);
        }
        self.ops
            .values()
            .find(|op| op.name.replace('.', "_") == flat)
    }

    /// Execute one operation on `workspace`, optionally recording an undo snapshot and emitting events.
    pub fn invoke(
        &self,
        sessions: &SessionManager,
        workspace: &str,
        op_name: &str,
        args: &Value,
        record_undo: bool,
    ) -> Result<Value, String> {
        let op = self.ops.get(op_name).ok_or_else(|| {
            format!(
                "unknown op {op_name:?}; call `catalog({{ action: \"search\", query: ... }})` to discover ops"
            )
        })?;
        let before_cells = if op.mutates {
            sessions.with_ws(workspace, |ws| Ok(ws.snapshot_cells())).ok()
        } else {
            None
        };
        if op.mutates && record_undo {
            let _ = sessions.with_ws_mut(workspace, |ws| {
                ws.push_undo();
                Ok(())
            });
        }
        let result = (op.handler)(sessions, workspace, args)?;
        if op.mutates {
            if let Ok((rev, blocks, after_cells)) = sessions.with_ws_mut(workspace, |ws| {
                ws.mark_mutated();
                Ok((ws.revision, ws.block_count(), ws.snapshot_cells()))
            }) {
                let delta = before_cells
                    .as_ref()
                    .map(|b| compute_cell_delta(b, &after_cells, INLINE_PATCH_LIMIT))
                    .unwrap_or_default();
                sessions.emit(WorkspaceEvent::Mutated {
                    id: workspace.to_string(),
                    rev,
                    op: op_name.to_string(),
                    blocks,
                    dirty_chunks: delta.dirty_chunks.clone(),
                    changed_blocks: delta.changed_blocks,
                });
                if delta.changed_blocks > 0 {
                    sessions.emit(WorkspaceEvent::BlocksDelta {
                        id: workspace.to_string(),
                        rev,
                        op: op_name.to_string(),
                        source: "edit".to_string(),
                        blocks,
                        changed_blocks: delta.changed_blocks,
                        dirty_chunks: delta.dirty_chunks,
                        truncated: delta.truncated,
                        set_blocks: delta.set_blocks,
                    });
                }
            }
        }
        Ok(result)
    }

    /// Execute an atomic JSON `batch` pipeline with `$steps.<id>.<json_pointer>` substitution.
    /// When `atomic` is true, any failing step automatically rolls back the workspace!
    pub fn execute_batch(
        &self,
        sessions: &SessionManager,
        workspace: &str,
        steps: &[Value],
        atomic: bool,
    ) -> Result<Value, String> {
        let pre_snap = if atomic {
            Some(sessions.with_ws(workspace, |ws| Ok(ws.capture_snapshot()))?)
        } else {
            None
        };

        let mut step_outputs: BTreeMap<String, Value> = BTreeMap::new();
        let mut results_summary: Vec<Value> = Vec::with_capacity(steps.len());
        let mut prev_out = Value::Null;

        for (idx, step) in steps.iter().enumerate() {
            let step_id = step
                .get("id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("step_{idx}"));
            let op_name = step
                .get("op")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("batch step {idx} ({step_id}) missing string `op`"))?;
            let raw_args = step.get("args").cloned().unwrap_or_else(|| json!({}));
            let resolved_args = resolve_refs(&raw_args, &step_outputs, &prev_out)
                .map_err(|e| format!("batch step {idx} ({step_id}, {op_name}): {e}"))?;

            match self.invoke(sessions, workspace, op_name, &resolved_args, false) {
                Ok(out) => {
                    prev_out = out.clone();
                    step_outputs.insert(step_id.clone(), out.clone());
                    results_summary.push(json!({
                        "id": step_id,
                        "op": op_name,
                        "ok": true,
                        "result": out
                    }));
                }
                Err(e) => {
                    if let Some(snap) = pre_snap {
                        let _ = sessions.with_ws_mut(workspace, |ws| {
                            ws.restore_snapshot(snap);
                            Ok(())
                        });
                    }
                    return Err(format!(
                        "batch rolled back at step {idx} ({step_id}, {op_name}): {e}"
                    ));
                }
            }
        }

        // Push a single undo entry representing the pre-batch state.
        if let Some(snap) = pre_snap {
            let _ = sessions.with_ws_mut(workspace, |ws| {
                ws.undo.push(snap);
                ws.redo.clear();
                Ok(())
            });
        }

        let summary = sessions.with_ws(workspace, |ws| Ok(ws.summary_json()))?;
        Ok(json!({
            "stepsExecuted": results_summary.len(),
            "atomic": atomic,
            "workspace": summary,
            "steps": results_summary
        }))
    }
}

/// Recursively resolve `$prev` and `$steps.<id>.<dot.or.slash.path>` references inside batch args.
fn resolve_refs(
    val: &Value,
    steps: &BTreeMap<String, Value>,
    prev: &Value,
) -> Result<Value, String> {
    match val {
        Value::String(s) if s == "$prev" => Ok(prev.clone()),
        Value::String(s) if s.starts_with("$prev.") => {
            let path = &s["$prev.".len()..];
            lookup_path(prev, path).ok_or_else(|| format!("unresolved ref {s:?}"))
        }
        Value::String(s) if s.starts_with("$steps.") => {
            let rest = &s["$steps.".len()..];
            let (id, sub) = rest.split_once('.').unwrap_or((rest, ""));
            let base = steps
                .get(id)
                .ok_or_else(|| format!("unknown batch step ref {id:?} in {s:?}"))?;
            if sub.is_empty() {
                Ok(base.clone())
            } else {
                lookup_path(base, sub).ok_or_else(|| format!("unresolved ref {s:?}"))
            }
        }
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(resolve_refs(item, steps, prev)?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                out.insert(k.clone(), resolve_refs(v, steps, prev)?);
            }
            Ok(Value::Object(out))
        }
        other => Ok(other.clone()),
    }
}

fn lookup_path(root: &Value, path: &str) -> Option<Value> {
    let mut cur = root;
    for seg in path.split('.') {
        if let Ok(idx) = seg.parse::<usize>() {
            cur = cur.get(idx)?;
        } else {
            cur = cur.get(seg)?;
        }
    }
    Some(cur.clone())
}
