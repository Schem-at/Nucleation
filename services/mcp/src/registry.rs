//! Single-source self-describing `OpRegistry` powering:
//! - Progressive `catalog` discovery (`domains`, `search`, `describe`, `sdk`)
//! - Auto-generated TypeScript `.d.ts` declarations (`nucleation://sdk/nuc.d.ts`)
//! - Direct `run`, atomic JSON `batch` (`$steps.<id>.<ptr>`), and QuickJS `exec`
//! - Both `--exposure compact` (with dynamic `enable_toolset`) and `--exposure flat` (`openai/mcpfs`)

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{json, Value};

use crate::protocol::ToolDef;
use crate::session::{compute_cell_delta, SessionManager, WorkspaceEvent, INLINE_PATCH_LIMIT};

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

impl OpSpec {
    /// Whether a client may call this without asking. `mutates` only covers the workspace's
    /// blocks: other operations write files, step the simulation or change server state.
    pub fn read_only(&self) -> bool {
        !self.mutates
            && match self.name {
                "sim.read" | "sim.read_bus" | "sim.trace_net" | "sim.machine_graph"
                | "sim.eval_settled" | "sim.test_cycles" => true,
                "ui.simulate" | "render.screenshot" | "collab.post_note" | "slime.test_flight" | "slime.render_flight"
                | "hdl.register_generator" | "hdl.remove_generator" => false,
                _ => !matches!(self.domain, "sim" | "export"),
            }
    }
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
                if op
                    .tags
                    .iter()
                    .any(|tag| tag.to_ascii_lowercase().contains(t))
                {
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
                    "readOnlyHint": op.read_only(),
                    "openWorldHint": false
                })),
            });
        }
        out
    }

    pub fn has_domain(&self, domain: &str) -> bool {
        self.ops.values().any(|op| op.domain == domain)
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
        crate::domains::check_arg_types(&op.args_schema, args)
            .map_err(|e| format!("{op_name}: {e}"))?;
        if !op.mutates {
            let result = guarded(op_name, || (op.handler)(sessions, workspace, args));
            if matches!(&result, Err(e) if e.contains(PANICKED)) {
                // The simulation may have stopped half way through a tick.
                let _ = sessions.with_ws_mut(workspace, |ws| {
                    ws.sim = None;
                    Ok(())
                });
            }
            return result;
        }
        if !sessions.deferred {
            return self.transaction(sessions, workspace, op_name, record_undo, |tx| {
                self.invoke(tx, workspace, op_name, args, false)
            });
        }
        let before = sessions.with_ws(workspace, |w| {
            Ok(crate::domains::scene::protected(w, op_name, args))
        })?;
        let began = sessions.with_ws_mut(workspace, |ws| {
            let began = ws.edit_start.is_none();
            if began {
                ws.edit_start = Some(ws.capture_snapshot());
            }
            ws.panel_metadata_only = (began || ws.panel_metadata_only)
                && matches!(op_name, "ui.define" | "ui.remove");
            let local = matches!(
                op_name,
                "schematic.fill" | "schematic.set_blocks" | "schematic.paste_workspace"
            ) || op_name.starts_with("scene.")
                || op_name.starts_with("ui.")
                || op_name.starts_with("terrain.")
                || op_name.starts_with("collab.")
                || op_name.starts_with("slime.")
                || op_name == "building.scatter"
                || op_name == "building.facade"
                || op_name == "building.extrude_path"
                || (op_name == "building.shape" && crate::domains::building::smooth(args));
            if !local {
                ws.full_delta = true;
                ws.index.take();
            }
            Ok(began)
        })?;
        let value = (op.handler)(sessions, workspace, args)?;
        if op_name != "collab.reserve"
            && sessions.with_ws(workspace, |w| {
                Ok(before != crate::domains::scene::protected(w, op_name, args))
            })?
        {
            return Err("operation intersects a reserved volume or visible scene object".into());
        }
        if began && op_name == "collab.merge" && value["applied"] == 0 {
            sessions.with_ws_mut(workspace, |w| {
                w.edit_start = None;
                Ok(())
            })?;
        }
        Ok(value)
    }

    /// Deferred calls share one undo boundary. Errors in reference resolution
    /// and JS evaluation follow the same rollback path as handler errors.
    pub(crate) fn transaction(
        &self,
        sessions: &SessionManager,
        id: &str,
        label: &str,
        undo: bool,
        run: impl FnOnce(&SessionManager) -> Result<Value, String>,
    ) -> Result<Value, String> {
        let edit = sessions.begin_edit(id)?;
        let tx = &edit.tx;
        let mut result = guarded(label, || run(tx));
        if !edit.has_writes() {
            return result;
        }
        let change = tx.with_ws_mut(id, |ws| {
            let Some(snap) = ws.edit_start.take() else {
                return Ok(None);
            };
            let points = std::mem::take(&mut ws.writes);
            let full = std::mem::take(&mut ws.full_delta);

            // Finalize connections after the whole batch, including branches
            // added after a trunk. No simulation or powered state is baked.
            if result.is_ok() && full {
                if let Some(board) = ws.hdl.as_mut() {
                    if let Err(error) = nucleation_hdl::verify::wires::resolve_wire_shapes(&mut board.router.tile.build) {
                        result = Err(error);
                    }
                }
            }
            if result.is_err() {
                let dirty = ws.sim_dirty;
                ws.restore_snapshot(snap);
                ws.sim_dirty = dirty;
                return Ok(None);
            }
            let mut old =
                crate::session::Workspace::new("", crate::session::WorkspaceKind::Schematic);
            old.restore_snapshot(snap);
            let delta = if full {
                compute_cell_delta(
                    &old.snapshot_cells(),
                    &ws.snapshot_cells(),
                    INLINE_PATCH_LIMIT,
                )
            } else {
                let mut d = crate::session::CellDelta::default();
                let mut dirty = BTreeSet::new();
                let mut patches = Vec::new();
                for (x, y, z) in points {
                    let after = ws.cell_state(x, y, z, false);
                    if old.cell_state(x, y, z, false) == after {
                        continue;
                    }
                    dirty.insert(crate::session::chunk_of(x, y, z));
                    d.changed_blocks += 1;
                    if d.changed_blocks <= INLINE_PATCH_LIMIT {
                        let (name, properties) = crate::session::parse_block_state_parts(
                            after.as_deref().unwrap_or("air"),
                        );
                        patches.push(crate::session::BlockPatchEntry {
                            x,
                            y,
                            z,
                            name,
                            properties,
                        });
                    }
                }
                d.dirty_chunks = dirty.into_iter().collect();
                d.truncated = d.changed_blocks > INLINE_PATCH_LIMIT;
                if !d.truncated {
                    d.set_blocks = Some(patches)
                }
                d
            };
            if undo {
                ws.undo.push(old.into_snapshot());
                if ws.undo.len() > crate::session::MAX_UNDO {
                    ws.undo.remove(0);
                }
                ws.redo.clear();
            }
            let dirty = ws.sim_dirty;
            ws.mark_mutated();
            if ws.panel_metadata_only {
                ws.sim_dirty = dirty;
            }
            ws.last_dirty = delta.dirty_chunks.len();
            if let Ok(output) = &mut result {
                if output.get("workspace").is_some_and(Value::is_object) {
                    output["workspace"] = ws.summary_json();
                } else if output.get("undoDepth").is_some() {
                    output
                        .as_object_mut()
                        .unwrap()
                        .extend(ws.summary_json().as_object().unwrap().clone());
                }
            }
            Ok(Some((ws.revision, ws.block_count(), delta)))
        })?;
        // Publish before subscribers receive the revision or request its chunks.
        let _publish = sessions.edit_lock.lock();
        drop(edit);
        if let Some((rev, blocks, d)) = change {
            sessions.emit(WorkspaceEvent::Mutated {
                id: id.into(),
                rev,
                op: label.into(),
                blocks,
                dirty_chunks: d.dirty_chunks.clone(),
                changed_blocks: d.changed_blocks,
            });
            if d.changed_blocks > 0 {
                sessions.emit(WorkspaceEvent::BlocksDelta {
                    id: id.into(),
                    rev,
                    op: label.into(),
                    source: "edit".into(),
                    blocks,
                    changed_blocks: d.changed_blocks,
                    dirty_chunks: d.dirty_chunks,
                    truncated: d.truncated,
                    set_blocks: d.set_blocks,
                });
            }
        }
        result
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
        if atomic && !sessions.deferred {
            return self
                .transaction(sessions, workspace, "batch", true, |tx| {
                    self.execute_batch(tx, workspace, steps, true)
                })
                .map_err(|e| format!("batch rolled back: {e}"));
        }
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
            let resolved_args = resolve_refs(&raw_args, &step_outputs, &prev_out, &mut MAX_RESOLVED_VALUES.clone())
                .map_err(|e| format!("batch step {idx} ({step_id}, {op_name}): {e}"))?;

            match self.invoke(sessions, workspace, op_name, &resolved_args, !atomic) {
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
                    return Err(format!("batch step {idx} ({step_id}, {op_name}): {e}"));
                }
            }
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

const PANICKED: &str = "failed with an internal error";

/// Turn a panic into an error, so the caller hears about it and the edit is rolled back.
fn guarded(op: &str, run: impl FnOnce() -> Result<Value, String>) -> Result<Value, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|p| {
        Err(format!("{op} {PANICKED} (please report it): {}", crate::tasks::panic_text(&*p)))
    })
}

/// Recursively resolve `$prev` and `$steps.<id>.<dot.or.slash.path>` references inside batch args.
fn resolve_refs(
    val: &Value,
    steps: &BTreeMap<String, Value>,
    prev: &Value,
    budget: &mut usize,
) -> Result<Value, String> {
    match val {
        Value::String(s) if s == "$prev" => copy_ref(prev, budget),
        Value::String(s) if s.starts_with("$prev.") => {
            let path = &s["$prev.".len()..];
            let found = lookup_path(prev, path).ok_or_else(|| format!("unresolved ref {s:?}"))?;
            copy_ref(found, budget)
        }
        Value::String(s) if s.starts_with("$steps.") => {
            let rest = &s["$steps.".len()..];
            let (id, sub) = rest.split_once('.').unwrap_or((rest, ""));
            let base = steps
                .get(id)
                .ok_or_else(|| format!("unknown batch step ref {id:?} in {s:?}"))?;
            if sub.is_empty() {
                copy_ref(base, budget)
            } else {
                let found = lookup_path(base, sub).ok_or_else(|| format!("unresolved ref {s:?}"))?;
                copy_ref(found, budget)
            }
        }
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(resolve_refs(item, steps, prev, budget)?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                out.insert(k.clone(), resolve_refs(v, steps, prev, budget)?);
            }
            Ok(Value::Object(out))
        }
        other => Ok(other.clone()),
    }
}

fn lookup_path<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = root;
    for seg in path.split('.') {
        cur = match cur {
            Value::Array(items) => items.get(seg.parse::<usize>().ok()?)?,
            other => other.get(seg)?,
        };
    }
    Some(cur)
}

/// The most values one step's references may expand to. Steps can hold their predecessor's
/// output more than once, which would otherwise double with every step.
const MAX_RESOLVED_VALUES: usize = 500_000;

fn copy_ref(v: &Value, budget: &mut usize) -> Result<Value, String> {
    fn charge(v: &Value, budget: &mut usize) -> Option<()> {
        *budget = budget.checked_sub(1)?;
        match v {
            Value::Array(items) => items.iter().try_for_each(|v| charge(v, budget)),
            Value::Object(fields) => fields.values().try_for_each(|v| charge(v, budget)),
            _ => Some(()),
        }
    }
    charge(v, budget).ok_or("the referenced step outputs are too large")?;
    Ok(v.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::WorkspaceKind;

    /// A handler that places a block, then hits a bug.
    fn faulty(mutates: bool) -> (OpRegistry, SessionManager) {
        let mut reg = crate::domains::build_registry();
        reg.register(OpSpec {
            name: "schematic.faulty",
            domain: "schematic",
            summary: "",
            tags: &[],
            mutates,
            long_running: false,
            args_schema: json!({ "properties": { "n": { "type": "integer" } } }),
            ts_sig: "",
            handler: std::sync::Arc::new(|sessions, id, _| {
                sessions.with_ws_mut(id, |ws| {
                    ws.put((0, 0, 0), "minecraft:stone")?;
                    panic!("a bug in the handler")
                })
            }),
        });
        let sessions = SessionManager::new();
        sessions.create("w", WorkspaceKind::Schematic, false, None, None).unwrap();
        (reg, sessions)
    }

    #[test]
    fn a_panicking_edit_is_rolled_back_and_the_workspace_still_works() {
        let (reg, sessions) = faulty(true);
        let err = reg.invoke(&sessions, "w", "schematic.faulty", &json!({}), true).unwrap_err();
        assert!(err.contains("a bug in the handler"), "{err}");
        sessions
            .with_ws("w", |ws| {
                assert_eq!((ws.block_count(), ws.revision, ws.undo.len()), (0, 0, 0));
                Ok(())
            })
            .unwrap();
        let blocks = json!({"blocks":[{"pos":[1,1,1],"state":"stone"}]});
        reg.invoke(&sessions, "w", "schematic.set_blocks", &blocks, true).unwrap();
    }

    #[test]
    fn a_panicking_read_does_not_lock_the_workspace() {
        let (reg, sessions) = faulty(false);
        assert!(reg.invoke(&sessions, "w", "schematic.faulty", &json!({}), true).is_err());
        assert!(sessions.with_ws("w", |ws| Ok(ws.revision)).is_ok());
        assert_eq!(sessions.list().len(), 1);
    }

    #[test]
    fn arguments_of_the_wrong_type_are_refused_and_null_means_left_out() {
        let (reg, sessions) = faulty(false);
        let run = |args: Value| reg.invoke(&sessions, "w", "schematic.palette", &args, false);
        assert!(run(json!({"top_n":"5"})).unwrap_err().contains("`top_n` must be \"integer\""));
        assert!(run(json!([1])).unwrap_err().contains("must be an object"));
        assert!(run(json!({"top_n":null})).is_ok());
        assert!(run(Value::Null).is_ok());
    }
}
