//! A scene is a stack of reusable local block maps over a normal schematic.
//! Remember the original state once per covered cell, including air.
use super::{box3, op, OpRegistry, SessionManager};
use crate::session::{Workspace, WorkspaceKind};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

type P = [i32; 3];
type V = [f64; 3];
type Cells = Arc<Vec<(P, String)>>;
#[derive(Default, Clone, Serialize, Deserialize)]
pub(crate) struct Scene {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub panels: BTreeMap<String, Arc<super::ui::Panel>>,
    pub nodes: Vec<Node>,
    pub underlay: Cells,
    pub cameras: BTreeMap<String, Camera>,
    reservations: BTreeMap<String, Reservation>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Node {
    pub name: String,
    pub parent: Option<String>,
    pub offset: P,
    pub pivot: V,
    pub visible: bool,
    pub cells: Cells,
    pub group: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Camera {
    pub position: V,
    pub target: V,
    pub fov: f64,
}
#[derive(Clone, Serialize, Deserialize)]
struct Reservation {
    owner: String,
    min: P,
    max: P,
}
impl Reservation {
    fn covers(&self, p: P) -> bool {
        (0..3).all(|i| p[i] >= self.min[i] && p[i] <= self.max[i])
    }
}
pub(crate) fn decode(v: &Value) -> Result<Scene, String> {
    v.get("scene")
        .map(|s| serde_json::from_value(s.clone()).map_err(|e| format!("scene: {e}")))
        .transpose()
        .map(Option::unwrap_or_default)
}
fn plus(a: P, b: P) -> Result<P, String> {
    let p = [0, 1, 2].map(|i| a[i].saturating_add(b[i]));
    if p.iter().any(|x| x.unsigned_abs() > 30_000_000) {
        return Err("object coordinate out of range".into());
    }
    Ok(p)
}
impl Scene {
    pub fn node(&self, n: &str) -> Result<&Node, String> {
        self.nodes
            .iter()
            .find(|v| v.name == n)
            .ok_or_else(|| format!("unknown object {n}"))
    }
    pub fn world(&self, n: &Node) -> Result<(P, bool), String> {
        let (mut p, mut on, mut parent) = (n.offset, n.visible, &n.parent);
        for _ in 0..=self.nodes.len() {
            let Some(name) = parent else {
                return Ok((p, on));
            };
            let node = self.node(name)?;
            p = plus(p, node.offset)?;
            on &= node.visible;
            parent = &node.parent;
        }
        Err("cycle in scene hierarchy".into())
    }
    fn reserved(&self, p: P, agent: &str) -> bool {
        self.reservations
            .values()
            .any(|r| r.owner != agent && r.covers(p))
    }
    fn occupied(&self, p: P) -> bool {
        self.underlay.binary_search_by_key(&p, |x| x.0).is_ok()
    }
    fn list(&self) -> Value {
        let nodes: Vec<_> = self
            .nodes
            .iter()
            .map(|n| json!({"name":n.name,"parent":n.parent,"offset":n.offset,"pivot":n.pivot,"visible":n.visible,"group":n.group,"panel":n.panel,"blocks":n.cells.len(),"worldOffset":self.world(n).ok().map(|v|v.0)}))
            .collect();
        json!({"objects":nodes,"cameras":self.cameras,"reservations":self.reservations})
    }
}
/// Guard legacy whole-schematic transformations as well as journalled writes.
/// Snapshot only the protected portions and compare after the operation.
pub(crate) fn protected(w: &Workspace, op: &str, a: &Value) -> BTreeMap<P, String> {
    let mut out = BTreeMap::new();
    let agent = a["agent"]
        .as_str()
        .or_else(|| {
            a["source_workspace"]
                .as_str()
                .filter(|_| op == "collab.merge")
        })
        .unwrap_or("");
    for r in w.scene.reservations.values().filter(|r| r.owner != agent) {
        w.visit_box(r.min.into(), r.max.into(), |p, b| {
            out.insert(p.into(), b);
        });
    }
    if !op.starts_with("scene.") && op != "ui.build" {
        for &([x, y, z], _) in w.scene.underlay.iter() {
            out.insert([x, y, z], w.cell_state(x, y, z, false).unwrap_or_default());
        }
    }
    out
}
// Block maps carry state strings. Avoid discarding an inventory, sign text
// or a cell owned by a different region when covering a base cell.
fn check_base(w: &Workspace, [x, y, z]: P) -> Result<(), String> {
    if w.schematic
        .get_block_entity(nucleation::block_position::BlockPosition::new(x, y, z))
        .is_some()
        || w.schematic.other_regions.values().any(|r| {
            r.get_block(x, y, z)
                .is_some_and(|b| b.name.as_str() != "minecraft:air")
        })
    {
        return Err(format!(
            "block entity or named region at [{x},{y},{z}] cannot be covered by an object"
        ));
    }
    Ok(())
}
pub(super) fn rebuild(w: &mut Workspace) -> Result<(), String> {
    let mut layer = BTreeMap::new();
    for n in &w.scene.nodes {
        let (off, on) = w.scene.world(n)?;
        if on {
            for (p, b) in n.cells.iter() {
                layer.insert(plus(*p, off)?, b.clone());
            }
        }
    }
    let old = std::mem::take(&mut w.scene.underlay);
    for &(p, ref state) in old.iter() {
        w.put(p.into(), state)?
    }
    let mut base = Vec::new();
    for (p, state) in layer {
        check_base(w, p)?;
        base.push((
            p,
            w.cell_state(p[0], p[1], p[2], false)
                .unwrap_or_else(|| "minecraft:air".into()),
        ));
        w.put(p.into(), &state)?;
    }
    w.scene.underlay = Arc::new(base);
    Ok(())
}
pub fn register(r: &mut OpRegistry) {
    r.register_domain(
        "scene",
        "Static objects, layers, reusable prefabs and camera views.",
    );
    for (name, summary, fields) in [
        (
            "scene.object",
            "Add local blocks, a workspace snapshot or an instance of an existing prefab.",
            "name:string parent?:string offset?:p pivot?:v visible?:boolean blocks?:array source_workspace?:string snapshot?:string prefab?:string",
        ),
        ("scene.extract", "Lift a box of existing blocks into a movable object. Its local origin is min.", "name:string min:p max:p pivot?:v"),
        ("scene.group", "Create a layer for child objects.", "name:string parent?:string offset?:p pivot?:v visible?:boolean"),
        (
            "scene.update",
            "Move, reparent, change pivot or show/hide an object or group. Empty parent detaches.",
            "name:string parent?:string offset?:p pivot?:v visible?:boolean",
        ),
        ("scene.remove", "Remove a leaf object or camera. Set recursive to delete children.", "name:string recursive?:boolean"),
        ("scene.list", "List layers, objects, cameras and reserved infrastructure.", ""),
        ("scene.camera", "Store a static perspective camera. Vertical FOV in degrees.", "name:string position:v target:v fov?:number"),
        ("scene.flatten", "Bake visible objects into the schematic and discard all object layers.", ""),
        ("collab.reserve", "Reserve an inclusive box for an agent. Release with release=true.", "name:string agent:string min?:p max?:p release?:boolean"),
        (
            "collab.merge",
            "Merge another workspace after a revision and protected-volume check. Policy report, skip or overwrite.",
            "source_workspace:string expected_revision:integer snapshot?:string offset?:p agent?:string policy?:string dry_run?:boolean",
        ),
    ] {
        op(r, name, summary, name != "scene.list", fields, run)
    }
}
fn read<T: serde::de::DeserializeOwned>(a: &Value, k: &str) -> Result<T, String> {
    serde_json::from_value(a[k].clone()).map_err(|e| format!("{k}: {e}"))
}
fn run(s: &SessionManager, id: &str, a: &Value, op: &str) -> Result<Value, String> {
    if op == "scene.list" {
        return s.with_ws(id, |w| Ok(w.scene.list()));
    }
    let source = a["source_workspace"].as_str();
    let tile = if let Some(src) = source {
        Some(
            s.extract_workspace_tile(src, a["snapshot"].as_str(), Some(false))?
                .0,
        )
    } else {
        None
    };
    let offset = if a.get("offset").is_some() {
        read::<P>(a, "offset")?
    } else {
        [0; 3]
    };
    s.with_ws_mut(id, |w| {
        if w.kind != WorkspaceKind::Schematic {
            return Err("scene operations require a schematic workspace".into());
        }
        if op == "collab.merge" {
            let expected = read::<u64>(a, "expected_revision")?;
            if expected != w.revision {
                return Err(format!("revision conflict: expected {expected}, current {}", w.revision));
            }
            let policy = a["policy"].as_str().unwrap_or("report");
            if !matches!(policy, "report" | "skip" | "overwrite") {
                return Err("unknown conflict policy".into());
            }
            let agent = a["agent"].as_str().or(source).unwrap_or("");
            let mut conflicts = Vec::new();
            let mut edits = Vec::new();
            let mut count = 0;
            for (p, state) in tile.ok_or("missing source_workspace")?.build.cells {
                let q = plus(p.into(), offset)?;
                let old = w.cell_state(q[0], q[1], q[2], false);
                if old.as_deref() == Some(&state) {
                    continue;
                }
                let protected = w.scene.reserved(q, agent) || w.scene.occupied(q);
                if protected || old.is_some() {
                    count += 1;
                    if conflicts.len() < 64 {
                        conflicts.push(json!({"pos":q,"protected":protected,"before":old,"incoming":state}))
                    }
                    if protected || policy != "overwrite" {
                        continue;
                    }
                }
                edits.push((q, state))
            }
            let apply = a["dry_run"] != true && (count == 0 || policy != "report");
            if apply {
                for (p, b) in &edits {
                    w.put((*p).into(), b)?
                }
            }
            return Ok(json!({"conflicts":conflicts,"conflictCount":count,"eligible":edits.len(),"applied":if apply{edits.len()}else{0}}));
        }
        if op == "scene.flatten" {
            w.scene.nodes.clear();
            w.scene.underlay = Default::default();
            return Ok(w.scene.list());
        }
        let name = a["name"].as_str().filter(|n| !n.is_empty()).ok_or("missing name")?.to_string();
        if op=="scene.extract" {
            if w.scene.node(&name).is_ok() || w.scene.cameras.contains_key(&name) { return Err("duplicate scene name".into()); }
            let (min,max)=box3(a)?;
            let mut cells=Vec::new();
            w.visit_box(min.into(),max.into(),|(x,y,z),state|{
                cells.push(([x-min[0],y-min[1],z-min[2]],state));
            });
            if cells.is_empty(){return Err("selection is empty".into())}
            for (p,_) in &cells{
                let q=plus(*p,min)?;
                if w.scene.occupied(q) || w.scene.reserved(q,a["agent"].as_str().unwrap_or("")) {
                   return Err("selection intersects another object or reservation".into())
                }
                check_base(w,q)?;
                w.put(q.into(),"minecraft:air")?;
            }
            w.scene.nodes.push(Node{name,parent:None,offset:min,pivot:if a.get("pivot").is_some(){read(a,"pivot")?}else{[0.;3]},visible:true,cells:Arc::new(cells),group:false,panel:None});
            rebuild(w)?;
            return Ok(w.scene.list())
        }
        let scene = &mut w.scene;
        match op {
            "collab.reserve" => {
                let owner = a["agent"].as_str().filter(|s| !s.is_empty()).ok_or("missing agent")?.to_string();
                if scene.reservations.get(&name).is_some_and(|r| r.owner != owner) {
                    return Err("reservation belongs to another agent".into());
                }
                if a["release"] == true {
                    scene.reservations.remove(&name).ok_or("unknown reservation")?;
                } else {
                    let (min, max) = box3(a)?;
                    if scene.reservations.values().any(|r| r.owner != owner && (0..3).all(|i| min[i] <= r.max[i] && max[i] >= r.min[i])) {
                        return Err("overlapping reservation".into());
                    }
                    scene.reservations.insert(name, Reservation { owner, min, max });
                }
                return Ok(scene.list());
            }
            "scene.camera" => {
                let position = read::<V>(a, "position")?;
                let target = read::<V>(a, "target")?;
                let fov = a["fov"].as_f64().unwrap_or(50.);
                if position == target || !(1.0..179.).contains(&fov) || scene.node(&name).is_ok() {
                    return Err("invalid view, FOV or duplicate object name".into());
                }
                scene.cameras.insert(name, Camera { position, target, fov });
                return Ok(scene.list());
            }
            "scene.remove" => {
                if scene.cameras.remove(&name).is_some() {
                    return Ok(scene.list());
                }
                scene.node(&name)?;
                let mut remove = BTreeSet::from([name]);
                loop {
                    let before = remove.len();
                    for n in &scene.nodes {
                        if n.parent.as_ref().is_some_and(|p| remove.contains(p)) {
                            remove.insert(n.name.clone());
                        }
                    }
                    if before == remove.len() {
                        break;
                    }
                }
                if remove.len() > 1 && a["recursive"] != true {
                    return Err("object has children".into());
                }
                scene.nodes.retain(|n| !remove.contains(&n.name));
            }
            _ => {
                if op != "scene.update" {
                    if scene.node(&name).is_ok() || scene.cameras.contains_key(&name) {
                        return Err("duplicate scene name".into());
                    }
                    let group = op == "scene.group";
                    let mut pivot = [0.; 3];
                    let cells: Cells = if group {
                        Default::default()
                    } else if let Some(src) = a["prefab"].as_str() {
                        let node = scene.node(src)?;
                        pivot = node.pivot;
                        node.cells.clone()
                    } else if let Some(t) = tile {
                        Arc::new(t.build.cells.into_iter().map(|(p, b)| (p.into(), b)).collect())
                    } else {
                        let mut blocks = BTreeMap::new();
                        for b in a["blocks"].as_array().ok_or("supply blocks, prefab or source_workspace")? {
                            let p = read::<P>(b, "pos")?;
                            let state = nucleation::BlockState::from_block_string(b["state"].as_str().ok_or("missing state")?)?;
                            if matches!(state.name.as_str(),"minecraft:air"|"air") {
                                return Err("object blocks must be non-air".into());
                            }
                            let state=if state.name.contains(':'){state.to_string()}else{format!("minecraft:{state}")};
                            blocks.insert(p, state);
                        }
                        Arc::new(blocks.into_iter().collect())
                    };
                    if !group && cells.is_empty() {
                        return Err("empty object".into());
                    }
                    scene.nodes.push(Node {
                        name: name.clone(),
                        parent: None,
                        offset,
                        pivot,
                        visible: true,
                        cells,
                        group,
                        panel: None,
                    });
                }
                let n = scene.nodes.iter_mut().find(|v| v.name == name).ok_or("unknown object")?;
                if a.get("offset").is_some() {
                    n.offset = offset
                }
                if a.get("pivot").is_some() {
                    n.pivot = read(a, "pivot")?
                }
                if a.get("visible").is_some() {
                    n.visible = read(a, "visible")?
                }
                if a.get("parent").is_some() {
                    n.parent = a["parent"].as_str().filter(|s| !s.is_empty()).map(String::from)
                }
            }
        }
        rebuild(w)?;
        Ok(w.scene.list())
    })
}
