//! Workspace panels. The browser only sees data. Actions run on demand with
//! a capability-limited registry, never with the server's full MCP surface.
use super::{scene, OpRegistry, SessionManager};
use crate::{code_exec, registry::OpSpec, session::WorkspaceKind};
use schemars::{generate::SchemaSettings, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

/// The one operation an action may call that writes a file, and only where `sandboxed` allows it.
const FILM: &str = "slime.render_flight";

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Panel {
    id: String,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    controls: Vec<Control>,
    #[serde(default)]
    presets: Vec<Preset>,
    actions: Vec<Action>,
    #[serde(default)]
    outputs: Vec<Output>,
    #[serde(default)]
    #[schemars(skip)]
    version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    last_build: Option<Value>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Control {
    id: String,
    label: String,
    kind: Kind,
    default: Value,
    min: Option<f64>,
    max: Option<f64>,
    step: Option<f64>,
    width: Option<u8>,
    color: Option<String>,
    #[serde(default)]
    options: Vec<Choice>,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Number,
    Range,
    Toggle,
    Select,
    Bits,
    Text,
    Color,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Choice {
    label: String,
    value: String,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Preset {
    label: String,
    values: BTreeMap<String, Value>,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Action {
    id: String,
    label: String,
    mode: Mode,
    /// QuickJS function body. Read params, use nuc and return an object keyed by output id.
    code: String,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema, PartialEq, Copy)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Simulation,
    Build,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Output {
    id: String,
    label: String,
    kind: Display,
    width: Option<u8>,
    color: Option<String>,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Display {
    Value,
    Bits,
    Flag,
}

fn identifier(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        || matches!(id, "__proto__" | "constructor" | "prototype")
    {
        return Err(format!(
            "invalid panel identifier {id:?} (use 1–64 letters, digits, _ or -)"
        ));
    }
    Ok(())
}
fn color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
}
fn bits(v: &Value, width: Option<u8>) -> bool {
    let n = width.unwrap_or(8);
    (1..=32).contains(&n) && v.as_u64().is_some_and(|x| x < (1u64 << n))
}
impl Control {
    fn accepts(&self, v: &Value) -> bool {
        match self.kind {
            Kind::Toggle => v.is_boolean(),
            Kind::Select => self.options.iter().any(|o| v == &o.value),
            Kind::Color => v.as_str().is_some_and(color),
            Kind::Text => v.as_str().is_some_and(|s| s.len() <= 4096),
            Kind::Bits => bits(v, self.width),
            Kind::Number | Kind::Range => {
                let Some(n) = v.as_f64() else { return false };
                let min = self.min.unwrap_or(0.);
                if self.min.is_some_and(|m| n < m) || self.max.is_some_and(|m| n > m) {
                    return false;
                }
                let step = self.step.unwrap_or(1.);
                let steps = (n - min) / step;
                step > 0. && (steps - steps.round()).abs() < 1e-7
            }
        }
    }
}
impl Panel {
    pub(crate) fn version(&self) -> &str {
        &self.version
    }
    fn params(&self, values: &BTreeMap<String, Value>) -> Result<Value, String> {
        let mut params = json!({});
        for key in values.keys() {
            if !self.controls.iter().any(|c| &c.id == key) {
                return Err(format!("unknown control {key}"));
            }
        }
        for c in &self.controls {
            let value = values.get(&c.id).unwrap_or(&c.default);
            if !c.accepts(value) {
                return Err(format!("invalid value for {}", c.id));
            }
            params[&c.id] = value.clone();
        }
        Ok(params)
    }
    fn validate(&self) -> Result<(), String> {
        identifier(&self.id)?;
        if self.title.trim().is_empty()
            || !(1..=16).contains(&self.actions.len())
            || self.controls.len() > 64
            || self.outputs.len() > 64
            || self.presets.len() > 64
        {
            return Err(
                "expected title, 1–16 actions, up to 64 controls, outputs and presets each".into(),
            );
        }
        for items in [
            self.actions
                .iter()
                .map(|a| (&a.id, &a.label))
                .collect::<Vec<_>>(),
            self.controls.iter().map(|c| (&c.id, &c.label)).collect(),
            self.outputs.iter().map(|o| (&o.id, &o.label)).collect(),
        ] {
            let mut seen = BTreeSet::new();
            for (key, label) in items {
                identifier(key)?;
                if !seen.insert(key) || label.trim().is_empty() {
                    return Err(format!("duplicate id or missing label for {key}"));
                }
            }
        }
        for c in &self.controls {
            if c.color.as_deref().is_some_and(|s| !color(s))
                || matches!(c.kind, Kind::Range)
                    && (c.min.is_none() || c.max.is_none() || c.min >= c.max)
                || matches!(c.kind, Kind::Select)
                    && (c
                        .options
                        .iter()
                        .map(|o| &o.value)
                        .collect::<BTreeSet<_>>()
                        .len()
                        != c.options.len()
                        || c.options.iter().any(|o| o.label.trim().is_empty()))
            {
                return Err(format!("invalid configuration for {}", c.id));
            }
        }
        for o in &self.outputs {
            if o.color.as_deref().is_some_and(|s| !color(s))
                || matches!(o.kind, Display::Bits) && !bits(&json!(0), o.width)
            {
                return Err(format!("invalid output {}", o.id));
            }
        }
        self.params(&BTreeMap::new())?;
        for preset in &self.presets {
            self.params(&preset.values)?;
        }
        for action in &self.actions {
            code_exec::validate_generator_js(&action.code)?;
        }
        Ok(())
    }
    fn readouts(&self, result: &Value) -> Result<Value, String> {
        let mut values = json!({});
        for o in &self.outputs {
            let Some(v) = result.get(&o.id) else { continue };
            let valid = match o.kind {
                Display::Value => {
                    v.is_boolean() || v.is_number() || v.as_str().is_some_and(|s| s.len() <= 4096)
                }
                Display::Bits => bits(v, o.width),
                Display::Flag => v.is_boolean() || matches!(v.as_u64(), Some(0 | 1)),
            };
            if !valid {
                return Err(format!("invalid output {}", o.id));
            }
            values[&o.id] = v.clone();
        }
        Ok(values)
    }
}

fn get(s: &SessionManager, ws: &str, id: &str) -> Result<Arc<Panel>, String> {
    s.with_ws(ws, |w| {
        w.scene
            .panels
            .get(id)
            .cloned()
            .ok_or_else(|| format!("unknown panel {id}"))
    })
}

fn manage(s: &SessionManager, ws: &str, a: &Value, op: &str) -> Result<Value, String> {
    if op == "ui.list" {
        return s.with_ws(ws, |w| {
            let mut panels = vec![];
            for p in w.scene.panels.values() {
                let mut public = json!(p);
                for action in public["actions"].as_array_mut().unwrap() {
                    action.as_object_mut().unwrap().remove("code");
                }
                panels.push(public);
            }
            Ok(json!({"panels":panels}))
        });
    }
    let id = a["id"].as_str().ok_or("missing panel id")?;
    if op == "ui.get" {
        let mut definition = json!(get(s, ws, id)?);
        definition.as_object_mut().unwrap().remove("version");
        definition.as_object_mut().unwrap().remove("last_build");
        return Ok(definition);
    }
    if op == "ui.remove" {
        return s.with_ws_mut(ws, |w| {
            w.scene.panels.remove(id).ok_or("unknown panel")?;
            Ok(json!({"removed":id}))
        });
    }
    if a.get("version").is_some() || a.get("last_build").is_some() {
        return Err("use ui.get for an editable definition".into());
    }
    if a.to_string().len() > 256 * 1024 {
        return Err("panel exceeds 256 KiB".into());
    }
    let mut panel: Panel =
        serde_json::from_value(a.clone()).map_err(|e| format!("invalid panel: {e}"))?;
    panel.validate()?;
    panel.version = uuid::Uuid::new_v4().to_string();
    let result = json!({"id":id,"version":panel.version});
    s.with_ws_mut(ws, |w| {
        if w.scene.panels.len() >= 16 && !w.scene.panels.contains_key(id) {
            return Err("workspace already has 16 panels".into());
        }
        w.scene.panels.insert(id.into(), Arc::new(panel));
        Ok(result)
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Request {
    id: String,
    action: String,
    #[serde(default)]
    values: BTreeMap<String, Value>,
    /// Reject clicks from an outdated copy of the form.
    version: Option<String>,
}

fn capabilities(reg: &OpRegistry, mode: Mode) -> OpRegistry {
    let mut allowed = OpRegistry::new();
    for op in reg.all_ops() {
        let permit = match mode {
            Mode::Build => matches!(
                op.name,
                "schematic.set_blocks" | "schematic.fill" | "building.shape"
            ),
            Mode::Simulation => matches!(
                op.name,
                "sim.load"
                    | "sim.step"
                    | "sim.sequence"
                    | "sim.pulse"
                    | "sim.step_until"
                    | "sim.poke"
                    | "sim.set_bus"
                    | "sim.read"
                    | "sim.read_bus"
                    | "sim.watch"
                    | "sim.wave"
                    | FILM
            ),
        };
        if !permit {
            continue;
        }
        let mut spec = op.clone();
        let run = spec.handler;
        let name = spec.name;
        spec.handler = Arc::new(move |s, id, args| {
            for field in ["ticks", "settle_ticks", "max_ticks"] {
                if args[field].as_u64().is_some_and(|v| v > 10_000) {
                    return Err("panel tick limit is 10000 per call".into());
                }
            }
            if name == "building.shape" {
                // Native shape rasterization runs outside the JS interrupt handler.
                for field in [
                    "radius",
                    "radii",
                    "height",
                    "major_radius",
                    "minor_radius",
                    "half_size",
                    "thickness",
                    "hollow",
                    "min",
                    "max",
                    "start",
                    "end",
                    "center",
                    "points",
                    "apex",
                ] {
                    fn bounded(v: &Value) -> bool {
                        match v {
                            Value::Array(a) => a.len() <= 256 && a.iter().all(bounded),
                            Value::Number(n) => n.as_f64().is_some_and(|x| x.abs() <= 64.),
                            _ => true,
                        }
                    }
                    if !bounded(&args[field]) {
                        return Err("panel shape exceeds local bounds of ±64".into());
                    }
                }
            }
            run(s, id, args)
        });
        allowed.register(spec);
    }
    allowed
}

/// Where a panel may write: a folder of its own in the session's exports, or in the temporary files.
fn render_dirs(s: &SessionManager) -> Vec<PathBuf> {
    let session = s.state_dir().map(|dir| match dir.parent() {
        Some(work) if dir.ends_with("state") => work.join("exports"),
        _ => dir.to_path_buf(),
    });
    let temp = std::env::temp_dir().join("nucleation-renders");
    session
        .map(|dir| dir.join("renders"))
        .into_iter()
        .chain([temp])
        .map(|dir| std::path::absolute(&dir).unwrap_or(dir))
        .collect()
}

/// The render folder and file that `raw` names. A plain or relative path lands in the first folder.
fn sandboxed(dirs: &[PathBuf], raw: &str) -> Result<(PathBuf, PathBuf), String> {
    let refused = || {
        let dirs: Vec<_> = dirs.iter().map(|d| d.display().to_string()).collect();
        format!("a panel may not write to {raw:?}: give a file name, or a path inside {}", dirs.join(" or "))
    };
    let path = Path::new(raw);
    let (root, inner) = if path.is_absolute() {
        // The system may spell the same folder in two ways, such as /var and /private/var.
        dirs.iter()
            .find_map(|dir| {
                let inside = |base: &Path| path.strip_prefix(base).ok().map(Path::to_path_buf);
                let inner = inside(dir).or_else(|| inside(&dir.canonicalize().ok()?))?;
                Some((dir, inner))
            })
            .ok_or_else(refused)?
    } else {
        (dirs.first().ok_or_else(refused)?, path.to_path_buf())
    };
    let mut target = root.clone();
    for part in inner.components() {
        match part {
            Component::CurDir => {}
            // A backslash or colon means something else on another system.
            Component::Normal(name)
                if name.to_str().is_some_and(|n| !n.contains(|c: char| c.is_control() || "\\:".contains(c))) =>
            {
                target.push(name)
            }
            _ => return Err(refused()),
        }
    }
    if &target == root {
        return Err(refused());
    }
    unlinked(root, &target)?;
    Ok((root.clone(), target))
}

/// Refuse a link anywhere from `root` down: it could lead out again.
fn unlinked(root: &Path, target: &Path) -> Result<(), String> {
    for at in target.ancestors().take_while(|p| p.starts_with(root)) {
        let Ok(found) = at.symlink_metadata() else { continue };
        if found.is_symlink() {
            return Err(format!("a panel may not write through the link {}", at.display()));
        }
        if found.is_dir() == (at == target) {
            return Err(format!("a panel cannot write {}: {} is in the way", target.display(), at.display()));
        }
    }
    Ok(())
}

/// What an action asked to have filmed.
struct Film {
    args: Value,
    root: PathBuf,
    target: PathBuf,
}

impl Film {
    /// Draw next to the target and move it there when done. The move replaces whatever is at the
    /// target instead of writing through it, and an old film survives a failed new one.
    fn draw(mut self, reg: &OpRegistry, s: &SessionManager, ws: &str) -> Result<Value, String> {
        let ext = self.target.extension().and_then(|e| e.to_str()).unwrap_or_default();
        let draft = self.root.join(format!(".{}.{ext}", uuid::Uuid::new_v4().simple()));
        self.args["path"] = json!(draft);
        let done = reg.invoke(s, ws, FILM, &self.args, false).and_then(|mut made| {
            let name = self.target.display().to_string();
            let folder = self.target.parent().unwrap_or(&self.root);
            std::fs::create_dir_all(folder).map_err(|e| format!("mkdir {}: {e}", folder.display()))?;
            unlinked(&self.root, &self.target)?;
            std::fs::rename(&draft, &self.target).map_err(|e| format!("write {name}: {e}"))?;
            made["path"] = json!(name);
            Ok(made)
        });
        if done.is_err() {
            let _ = std::fs::remove_file(&draft);
        }
        done
    }
}

type FilmRequest = Arc<parking_lot::Mutex<Option<Film>>>;

/// `reg` for one run of an action. Filming in it checks the path and leaves the drawing for
/// later: it takes longer than a script may run, and nobody could edit in the meantime.
fn with_film_request(reg: &OpRegistry) -> (OpRegistry, FilmRequest) {
    let (mut reg, request) = (reg.clone(), FilmRequest::default());
    if let Some(mut op) = reg.get(FILM).cloned() {
        let slot = request.clone();
        op.handler = Arc::new(move |s, _, args| {
            let raw = args["path"].as_str().ok_or("missing `path`, for example flight.gif")?;
            let (root, target) = sandboxed(&render_dirs(s), raw)?;
            let mut slot = slot.lock();
            if slot.is_some() {
                return Err("an action can film one flight".into());
            }
            let path = json!({"path":target});
            *slot = Some(Film { args: args.clone(), root, target });
            Ok(path)
        });
        reg.register(op);
    }
    (reg, request)
}

fn execute(
    reg: &OpRegistry,
    mode: Mode,
    s: &SessionManager,
    ws: &str,
    args: &Value,
) -> Result<Value, String> {
    let guard = s.edit_lock.lock();
    let req: Request = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
    let panel = get(s, ws, &req.id)?;
    if req.version.as_ref().is_some_and(|v| v != &panel.version) {
        return Err("panel changed, refresh before running".into());
    }
    let action = panel
        .actions
        .iter()
        .find(|a| a.id == req.action && a.mode == mode)
        .ok_or("unknown action or wrong mode")?;
    let params = panel.params(&req.values)?;
    let code = format!(
        "const params = JSON.parse({});\n{}",
        json!(params.to_string()),
        action.code
    );
    if mode == Mode::Simulation {
        if s.with_ws(ws, |w| Ok(w.sim_dirty || w.sim.is_none()))? {
            reg.invoke(s, ws, "sim.load", &json!({}), false)?;
        }
        let (scripted, request) = with_film_request(reg);
        let out = code_exec::run_js_exec(&scripted, s, ws, &code, true, 5000, None)?;
        let mut result = json!({"outputs":panel.readouts(&out["return"])?,"tick":out["workspace"]["sim"]["tick"]});
        drop(guard);
        let film = request.lock().take();
        if let Some(film) = film {
            result["film"] = film.draw(reg, s, ws)?;
        }
        return Ok(result);
    }
    if s.with_ws(ws, |w| Ok(w.kind != WorkspaceKind::Schematic))? {
        return Err("build panels require a schematic workspace".into());
    }
    // Stage a fresh build so shrinking an object never leaves old cells behind.
    // Publish through the normal scene underlay and the caller's undo boundary.
    let scratch = SessionManager::new();
    scratch.create("layer", WorkspaceKind::Schematic, false, None, None)?;
    let out = code_exec::run_js_exec(reg, &scratch, "layer", &code, true, 5000, None)?;
    let outputs = panel.readouts(&out["return"])?;
    let cells = scratch.with_ws("layer", |w| Ok(w.snapshot_cells()))?;
    let count = cells.len();
    if count > 500_000 {
        return Err("panel generated more than 500000 blocks".into());
    }
    let cells = Arc::new(cells.into_iter().map(|(p, b)| (p.into(), b)).collect());
    let name = format!("ui-{}", panel.id);
    s.with_ws_mut(ws, |w| {
        if let Some(node) = w.scene.nodes.iter_mut().find(|n| n.name == name) {
            if node.panel.as_deref() != Some(&panel.id) {
                return Err(format!("unrelated scene object already named {name}"));
            }
            node.cells = cells;
        } else {
            if w.scene.cameras.contains_key(&name) {
                return Err(format!("scene camera already named {name}"));
            }
            w.scene.nodes.push(scene::Node {
                name: name.clone(),
                parent: None,
                offset: [0; 3],
                pivot: [0.; 3],
                visible: true,
                group: false,
                panel: Some(panel.id.clone()),
                cells,
            });
        }
        scene::rebuild(w)?;
        // Parameters travel with the same undo snapshot as their geometry.
        let state = Arc::make_mut(w.scene.panels.get_mut(&panel.id).ok_or("panel removed")?);
        state.last_build = Some(json!({"values":params, "outputs":outputs, "blocks":count}));
        state.version = uuid::Uuid::new_v4().to_string();
        Ok(json!({"outputs":outputs,"object":name,"blocks":count,"version":state.version}))
    })
}

fn schema<T: JsonSchema>() -> Value {
    let settings = SchemaSettings::draft07().with(|s| s.inline_subschemas = true);
    json!(settings.into_generator().into_root_schema_for::<T>())
}

pub(super) fn register(reg: &mut OpRegistry) {
    reg.register_domain("ui","Persistent Studio controls and presets with sandboxed simulation or parametric build actions.");
    reg.register(OpSpec{
        name:"ui.define",domain:"ui",tags:&["panel","controls","studio"],mutates:true,long_running:false,
        summary:"Create or replace a workspace panel. Controls supply params to server-side QuickJS actions. Return named outputs. Bits default to width 8, numeric step defaults to 1, colors use #rrggbb.",
        ts_sig:"(args: {id:string; title:string; description?:string; controls?:Array<{id:string;label:string;kind:'range'|'number'|'bits'|'toggle'|'select'|'text'|'color';default:any;min?:number;max?:number;step?:number;width?:number;color?:string;options?:Array<{label:string;value:string}>}>;presets?:Array<{label:string;values:Record<string,any>}>;actions:Array<{id:string;label:string;mode:'simulation'|'build';code:string}>;outputs?:Array<{id:string;label:string;kind:'value'|'bits'|'flag';width?:number;color?:string}>}): {id:string;version:string}",
        args_schema:schema::<Panel>(),handler:Arc::new(|s,w,a|manage(s,w,a,"ui.define")),
    });
    super::op(
        reg,
        "ui.list",
        "List workspace panels without executable source.",
        false,
        "",
        manage,
    );
    super::op(
        reg,
        "ui.get",
        "Read an editable panel definition including action code.",
        false,
        "id:string",
        manage,
    );
    super::op(
        reg,
        "ui.remove",
        "Detach a panel, preserving its last build as a scene object.",
        true,
        "id:string",
        manage,
    );
    for (name,mode,summary) in [
        ("ui.simulate",Mode::Simulation,"Run a panel action on the live simulator with nuc.sim. Loads automatically when needed. Live steps cannot be undone. An action may also film one flight of the build with nuc.slime.render_flight, into the session's render folder."),
        ("ui.build",Mode::Build,"Regenerate one undoable scene object using nuc.building.shape, nuc.schematic.fill and set_blocks in an empty local layer."),
    ]{
        let allowed=capabilities(reg,mode);
        reg.register(OpSpec{name,domain:"ui",summary,tags:&["panel","studio"],mutates:mode==Mode::Build,long_running:true,
            args_schema:schema::<Request>(),ts_sig:"(args: {id:string;action:string;values?:Record<string,any>;version?:string}): {outputs:Record<string,any>;tick?:number;film?:{path:string;frames:number;bytes:number;[k:string]:any};blocks?:number;object?:string;version?:string}",
            handler:Arc::new(move|s,w,a|execute(&allowed,mode,s,w,a))});
    }
}
