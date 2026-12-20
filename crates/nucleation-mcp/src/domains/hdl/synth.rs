//! Custom-hardware-first HDL synthesis MCP ops (`hdl.plan_synth` / `hdl.apply_synth`).
//!
//! Automatically binds registered JS tile generators (`hdl.register_generator`) and
//! reusable workspaces into `nucleation_hdl::HardwareLibrary`, enforcing `SynthPolicy`
//! (default `custom_first`: blocks default HDL register synthesis unless a custom
//! `"register"` tool is registered).

use super::*;
use crate::session::SessionManager;
use nucleation_hdl::{
    BoardSynthesizer, CellResolution, HardwareLibrary, HardwareRequest, HdlError, PlanObjective,
    SynthPolicy,
};
use schemars::{generate::SchemaSettings, JsonSchema};
use serde::Deserialize;

fn schema<T: JsonSchema>() -> Value {
    let settings = SchemaSettings::draft07().with(|s| s.inline_subschemas = true);
    json!(settings.into_generator().into_root_schema_for::<T>())
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum PolicyArg {
    /// Block default HDL register synthesis; allow combinational glue fallback.
    CustomFirst,
    /// Block ALL default HDL synthesis (registers and combinational logic).
    CustomOnly,
    /// Prefer custom hardware when registered, allow default fallback otherwise.
    AllowDefault,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ObjectiveArg {
    Speed,
    Compact,
    Balanced,
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum ProviderSpec {
    Generator {
        generator: String,
        #[serde(default)]
        params: Option<Value>,
    },
    Workspace {
        workspace: String,
        snapshot: Option<String>,
    },
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SynthArgs {
    /// Flat or hierarchical (`.subckt`) BLIF netlist.
    blif: String,
    /// Optional design name (defaults to `"design"`).
    name: Option<String>,
    /// Synthesis policy (defaults to `"custom_first"` — blocks default register generation).
    policy: Option<PolicyArg>,
    /// Additional cell kinds that must be satisfied by custom hardware.
    #[serde(default)]
    required_custom: Vec<String>,
    /// Optional explicit overrides mapping cell kind (e.g. `"register"`, `"mux"`)
    /// to a registered JS generator or reusable workspace. Registered generators
    /// whose names match a cell kind are also auto-discovered automatically.
    #[serde(default)]
    providers: BTreeMap<String, ProviderSpec>,
    /// AutoBoardPlanner optimization objective (defaults to `"balanced"`).
    objective: Option<ObjectiveArg>,
}

fn register_js_provider(
    library: &mut HardwareLibrary,
    kind: String,
    code: String,
    extra_params: Option<Value>,
) {
    library.register_fn(kind, move |req: &HardwareRequest| {
        let mut params = serde_json::Map::new();
        if let Some(Value::Object(map)) = &extra_params {
            for (k, v) in map {
                params.insert(k.clone(), v.clone());
            }
        }
        params.insert("instance".into(), json!(req.instance));
        params.insert("kind".into(), json!(req.kind));
        params.insert("width".into(), json!(req.width));
        params.insert("inputs".into(), json!(req.inputs));
        params.insert("outputs".into(), json!(req.outputs));
        params.insert("init".into(), json!(req.init));
        if !req.params.is_empty() {
            params.insert("params".into(), json!(req.params));
        }
        let generated = code_exec::run_generator_js(&code, &Value::Object(params))
            .map_err(HdlError::Layout)?;
        let (_, tile) = build_tile_from_spec(&generated, 0, false, false)
            .map_err(HdlError::Layout)?;
        Ok(tile)
    });
}

fn build_library(
    sessions: &SessionManager,
    ws_id: &str,
    providers: &BTreeMap<String, ProviderSpec>,
) -> Result<HardwareLibrary, String> {
    let mut library = HardwareLibrary::new();

    // 0. Auto-discover reusable JS hardware tools stored in `<workfolder>/library/*.js`.
    if let Some(lib_dir) = sessions.library_dir() {
        if let Ok(entries) = std::fs::read_dir(&lib_dir) {
            let mut files: Vec<std::path::PathBuf> = entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("js"))
                .collect();
            files.sort();
            for path in files {
                if let (Some(stem), Ok(code)) = (
                    path.file_stem().and_then(|s| s.to_str()),
                    std::fs::read_to_string(&path),
                ) {
                    if !stem.is_empty() && !stem.starts_with('.') {
                        register_js_provider(&mut library, stem.to_string(), code, None);
                    }
                }
            }
        }
    }

    // 1. Auto-discover all registered JS generators by their registered name
    //    (overrides any disk library tool of the same name for this session).
    for gen in sessions.list_generators() {
        register_js_provider(&mut library, gen.name, gen.code, None);
    }

    // 2. Apply explicit provider bindings (can alias or bind workspaces).
    for (kind, spec) in providers {
        match spec {
            ProviderSpec::Generator { generator, params } => {
                let gen = sessions.get_generator(generator).ok_or_else(|| {
                    format!(
                        "unknown generator {generator:?} for provider {kind:?}; register it via `hdl.register_generator`"
                    )
                })?;
                register_js_provider(&mut library, kind.clone(), gen.code, params.clone());
            }
            ProviderSpec::Workspace {
                workspace,
                snapshot,
            } => {
                if workspace == ws_id {
                    return Err(format!(
                        "provider {kind:?} cannot reference the target workspace {ws_id:?}"
                    ));
                }
                let (tile, _, _) =
                    sessions.extract_workspace_tile(workspace, snapshot.as_deref(), None)?;
                if tile.build.cells.is_empty() {
                    return Err(format!(
                        "workspace {workspace:?} for provider {kind:?} has no blocks"
                    ));
                }
                library.register_tile(kind.clone(), tile);
            }
        }
    }

    Ok(library)
}

fn resolution_json(r: &CellResolution) -> Value {
    match r {
        CellResolution::Custom {
            instance,
            kind,
            width,
        } => json!({ "status": "custom", "instance": instance, "kind": kind, "width": width }),
        CellResolution::DefaultSynth {
            instance,
            kind,
            width,
        } => json!({ "status": "default_synth", "instance": instance, "kind": kind, "width": width }),
        CellResolution::Blocked {
            instance,
            kind,
            reason,
        } => json!({ "status": "blocked", "instance": instance, "kind": kind, "reason": reason }),
    }
}

fn run_synth(sessions: &SessionManager, ws_id: &str, args: &Value, apply: bool) -> Result<Value, String> {
    let a: SynthArgs = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
    let name = a.name.as_deref().unwrap_or("design");

    let mut policy = match a.policy.unwrap_or(PolicyArg::CustomFirst) {
        PolicyArg::CustomFirst => SynthPolicy::custom_first(),
        PolicyArg::CustomOnly => SynthPolicy::custom_only(),
        PolicyArg::AllowDefault => SynthPolicy::allow_default_fallback(),
    };
    for kind in &a.required_custom {
        policy = policy.require_custom(kind.clone());
    }

    let objective = match a.objective.unwrap_or(ObjectiveArg::Balanced) {
        ObjectiveArg::Speed => PlanObjective::Speed,
        ObjectiveArg::Compact => PlanObjective::Compact,
        ObjectiveArg::Balanced => PlanObjective::Balanced,
    };

    let library = build_library(sessions, ws_id, &a.providers)?;
    let synth = BoardSynthesizer::new(&library, policy);
    let audit = synth.audit_blif(&a.blif).map_err(|e| e.to_string())?;
    let resolutions: Vec<Value> = audit.resolutions.iter().map(resolution_json).collect();

    if !audit.is_allowed() {
        let reasons = audit.blocked_reasons();
        if apply {
            return Err(reasons.join("; "));
        }
        return Ok(json!({
            "allowed": false,
            "uses_default_synthesis": audit.uses_default_synthesis(),
            "blocked_reasons": reasons,
            "resolutions": resolutions,
            "registered_providers": library.kinds()
        }));
    }

    let board = synth
        .synthesize_blif(&a.blif, name, objective)
        .map_err(|e| e.to_string())?;

    let (lo, hi) = if board.tile.build.cells.is_empty() {
        ((0, 0, 0), (0, 0, 0))
    } else {
        board.tile.build.bounds()
    };
    let custom_instances: Vec<Value> = board
        .custom_instances
        .iter()
        .map(|c| {
            json!({
                "instance": c.instance,
                "kind": c.kind,
                "width": c.width,
                "blocks": c.blocks
            })
        })
        .collect();
    let placements = board
        .planned
        .as_ref()
        .map(|p| json!(p.placements))
        .unwrap_or_else(|| json!({}));

    let result = json!({
        "allowed": true,
        "applied": apply,
        "uses_default_synthesis": !board.default_synthesized.is_empty(),
        "resolutions": resolutions,
        "custom_instances": custom_instances,
        "default_synthesized": board.default_synthesized,
        "registered_providers": library.kinds(),
        "blocks": board.tile.build.cells.len(),
        "bounds": { "min": [lo.0, lo.1, lo.2], "max": [hi.0, hi.1, hi.2] },
        "drc_clean": board.drc_issues.is_empty(),
        "drc_issue_count": board.drc_issues.len(),
        "placements": placements,
        "inputs": board.tile.inputs,
        "outputs": board.tile.outputs
    });

    if apply {
        let mut hdl_state = HdlBoardState::default();
        if let Some(planned) = board.planned {
            hdl_state.router.tile = planned.tile;
            hdl_state.router.timing = planned.timing;
        } else {
            hdl_state.router.tile = board.tile;
        }
        sessions.with_ws_mut(ws_id, |ws| {
            let hdl = ensure_hdl(ws)?;
            let tile = &hdl.router.tile;
            if !hdl.instances.is_empty()
                || !tile.build.cells.is_empty()
                || !tile.inputs.is_empty()
                || !tile.outputs.is_empty()
            {
                return Err("apply_synth requires an empty HDL workspace".into());
            }
            *hdl = hdl_state;
            Ok(())
        })?;
    }

    Ok(result)
}

pub(super) fn register(reg: &mut OpRegistry) {
    for apply in [false, true] {
        reg.register(OpSpec {
            name: if apply { "hdl.apply_synth" } else { "hdl.plan_synth" },
            domain: "hdl",
            mutates: apply,
            long_running: true,
            summary: if apply {
                "Synthesize a flat or hierarchical (.subckt) BLIF design using registered custom hardware tools first (blocking default register generation by default) and install it onto an empty HDL workspace."
            } else {
                "Audit and preview custom-hardware-first BLIF synthesis against registered JS generators and workspaces, reporting policy blocks before any default generator runs."
            },
            tags: &["hdl", "synth", "blif", "custom", "hardware", "policy", "register", "autoplan"],
            args_schema: schema::<SynthArgs>(),
            ts_sig: "(args: { blif:string; name?:string; policy?:'custom_first'|'custom_only'|'allow_default'; required_custom?:string[]; providers?:Record<string,{generator:string;params?:Record<string,any>}|{workspace:string;snapshot?:string}>; objective?:'speed'|'compact'|'balanced' }): { allowed:boolean; uses_default_synthesis:boolean; resolutions:any[]; custom_instances?:any[]; default_synthesized?:string[]; blocks?:number; drc_clean?:boolean; placements?:Record<string,P3>; inputs?:Record<string,P3[]>; outputs?:Record<string,P3[]> }",
            handler: Arc::new(move |s, w, a| run_synth(s, w, a, apply)),
        });
    }
}
