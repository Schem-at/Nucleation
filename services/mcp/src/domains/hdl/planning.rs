use super::*;
use crate::session::SessionManager;
use nucleation_hdl::routing::{
    AutoBoardPlanner, BusNetSpec, BusOptions, BusRouteMode, MacroSpec, PlanLimits, PlanObjective,
};
use schemars::{generate::SchemaSettings, JsonSchema};
use serde::Deserialize;

fn schema<T: JsonSchema>() -> Value {
    let settings = SchemaSettings::draft07().with(|s| s.inline_subschemas = true);
    json!(settings.into_generator().into_root_schema_for::<T>())
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum Pins {
    Explicit(Vec<Point>),
    Stack(Stack),
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Stack {
    origin: Point,
    width: u16,
    pitch: u16,
    group_bits: u16,
    group_pitch: u16,
}

impl Pins {
    fn expand(&self) -> Result<Vec<Point>, String> {
        match self {
            Pins::Explicit(v) => Ok(v.clone()),
            Pins::Stack(s) => nucleation_hdl::routing::stacked_pins(
                s.origin,
                s.width,
                s.pitch,
                s.group_bits,
                s.group_pitch,
            )
            .map_err(|e| e.to_string()),
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Bundle {
    prefix: String,
    from: Pins,
    to: Pins,
    /// An explicit lane or signed stub pins the original X-first route.
    z_lane: Option<i32>,
    x_stub_in: Option<i32>,
    x_stub_out: Option<i32>,
    span: Option<usize>,
    max_delay_gt: Option<u32>,
    max_skew_gt: Option<u32>,
    #[serde(default)]
    slab_separators: bool,
    /// Flat supports in bit order. Prefer colored concrete. Use one entry or one per bit. Required insulating floors stay transparent.
    #[serde(default)]
    supports: Vec<String>,
}

fn bus(s: &SessionManager, id: &str, args: &Value, apply: bool) -> Result<Value, String> {
    let a: Bundle = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
    let options = BusOptions {
        z_lane: a.z_lane,
        x_stub_in: a.x_stub_in,
        x_stub_out: a.x_stub_out,
        span: a.span,
        max_delay_gt: a.max_delay_gt,
        max_skew_gt: a.max_skew_gt,
        slab_separators: a.slab_separators,
        supports: a.supports,
    };
    let from = a.from.expand()?;
    let to = a.to.expand()?;
    let ends = || from.iter().chain(&to).copied();
    check_span(ends())?;
    if let (Some(z), Some((x, y, _))) = (a.z_lane, ends().next()) {
        check_span(ends().chain([(x, y, z)]))?;
    }
    for stub in [a.x_stub_in, a.x_stub_out].into_iter().flatten() {
        check_span([(0, 0, 0), (stub, 0, 0)])?;
    }
    let solve = |router: &BoardRouter| {
        router
            .plan_bus(&a.prefix, &from, &to, &options)
            .map_err(|e| e.to_string())
    };
    let describe = |p: &nucleation_hdl::BusPlan| {
        json!({
            "prefix":a.prefix,"separators":p.separators,"bits":p.paths.len(),"max_delay_gt":p.max_delay_gt,"skew_gt":p.skew_gt,
            "total_repeaters":p.repeaters,"length":p.length,"paths":p.paths,
            "delays_gt":p.timings.iter().map(|t|t.delay_gt).collect::<Vec<_>>(),
            "attempted":p.attempted,"feasible":p.feasible
        })
    };
    if apply {
        s.with_ws_mut(id, |ws| {
            let board = ensure_hdl(ws)?;
            let plan = solve(&board.router)?;
            let report = describe(&plan);
            board.router = plan.router;
            Ok(report)
        })
    } else {
        s.with_ws(id, |ws| {
            Ok(describe(&solve(
                &ws.hdl.as_ref().ok_or("use an HDL workspace")?.router,
            )?))
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Vertical {
    prefix: String,
    /// Each tuple is [shaft_x, shaft_z, source_y, destination_y].
    lanes: Vec<(i32, i32, i32, i32)>,
    entry_from: String,
    exit_to: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Module {
    name: String,
    workspace: String,
    snapshot: Option<String>,
    group: Option<u32>,
    fixed_origin: Option<Point>,
    y_offset: Option<i32>,
    #[serde(default)]
    mirror_x: bool,
    #[serde(default)]
    mirror_z: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Direct,
    WireOr,
    AutoCross,
    VerticalControl,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Net {
    name: String,
    /// Producer instance.output
    from: String,
    /// Consumer instance.input
    to: String,
    mode: Option<Mode>,
    weight: Option<u32>,
    /// [source offset, destination offset, width]
    slice: Option<(u32, u32, u32)>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Objective {
    Speed,
    Compact,
    Balanced,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Layout {
    macros: Vec<Module>,
    buses: Vec<Net>,
    objective: Option<Objective>,
    max_dims: Option<Point>,
    max_bus_delay_gt: Option<u32>,
}

fn layout(s: &SessionManager, id: &str, args: &Value, apply: bool) -> Result<Value, String> {
    let a: Layout = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
    let mut planner = AutoBoardPlanner::new(match a.objective.unwrap_or(Objective::Balanced) {
        Objective::Speed => PlanObjective::Speed,
        Objective::Compact => PlanObjective::Compact,
        Objective::Balanced => PlanObjective::Balanced,
    });
    check_span(a.macros.iter().filter_map(|m| m.fixed_origin))?;
    check_span(a.macros.iter().filter_map(|m| Some((0, m.y_offset?, 0))).chain([(0, 0, 0)]))?;
    let mut sources = Vec::new();
    for m in &a.macros {
        if m.workspace == id {
            return Err("a layout cannot contain its own workspace".into());
        }
        let (tile, revision, kind) =
            s.extract_workspace_tile(&m.workspace, m.snapshot.as_deref(), None)?;
        if tile.build.cells.is_empty() {
            return Err(format!("empty macro {}", m.name));
        }
        let mut spec = MacroSpec::new(&m.name, tile)
            .group(m.group.unwrap_or(0))
            .y_offset(m.y_offset.unwrap_or(0))
            .mirror_x(m.mirror_x)
            .mirror_z(m.mirror_z);
        spec.fixed_origin = m.fixed_origin;
        planner.add_macro(spec);
        sources.push((revision, kind));
    }
    for n in &a.buses {
        let (src, out) = n
            .from
            .split_once('.')
            .ok_or("from must be instance.output")?;
        let (dst, input) = n.to.split_once('.').ok_or("to must be instance.input")?;
        let mut bus = BusNetSpec::new(&n.name, src, out, dst, input)
            .weight(n.weight.unwrap_or(1))
            .mode(match n.mode.as_ref().unwrap_or(&Mode::Direct) {
                Mode::Direct => BusRouteMode::DirectChannel,
                Mode::WireOr => BusRouteMode::WireOr,
                Mode::AutoCross => BusRouteMode::AutoCross,
                Mode::VerticalControl => BusRouteMode::VerticalControl,
            });
        if let Some((x, y, w)) = n.slice {
            bus = bus.slice(x as usize, y as usize, w as usize);
        }
        planner.add_bus(bus);
    }
    let plan = planner
        .solve_with_limits(PlanLimits {
            max_dims: a.max_dims,
            max_bus_delay_gt: a.max_bus_delay_gt,
        })
        .map_err(|e| e.to_string())?;
    let r = &plan.report;
    let candidates=r.candidates.iter().map(|c|json!({"topology":c.topology,"dims":c.dims,"blocks":c.blocks,"drc_violations":c.drc_violations,"weighted_hpwl":c.weighted_hpwl,"max_bus_delay_gt":c.max_bus_delay_gt})).collect::<Vec<_>>();
    let result = json!({"topology":r.selected_topology,"placements":plan.placements,"dims":r.dims,"blocks":r.blocks,
        "max_bus_delay_gt":r.max_bus_delay_gt,"routed_bits":r.routed_bits,"routed_buses":r.routed_buses,
        "attempted":r.candidates_attempted,"feasible":r.candidates_feasible,"candidates":candidates,"rejected":r.rejected,
        "source_revisions":a.macros.iter().zip(&sources).map(|(m,(rev,_))|(&m.name,*rev)).collect::<BTreeMap<_,_>>()});
    if apply {
        let mut board = HdlBoardState::default();
        let mut deps = Vec::new();
        for ((m, spec), (revision, kind)) in a.macros.iter().zip(planner.macros()).zip(sources) {
            let origin = *plan
                .placements
                .get(&m.name)
                .ok_or("missing planned origin")?;
            let tile = mirror(
                spec.tile.clone(),
                if m.mirror_x { -1 } else { 1 },
                if m.mirror_z { -1 } else { 1 },
            );
            place_tile_and_record(
                &mut board, &m.name, &kind, tile, origin, m.mirror_x, m.mirror_z,
            )?;
            deps.push(WorkspaceDependency {
                source_workspace: m.workspace.clone(),
                source_snapshot: m.snapshot.clone(),
                source_revision: revision,
                instance_name: m.name.clone(),
                origin: [origin.0, origin.1, origin.2],
                embedded_at_ms: now_unix_ms(),
            });
        }
        board.router.tile = plan.tile;
        board.router.timing = plan.timing;
        s.with_ws_mut(id, |ws| {
            let hdl = ensure_hdl(ws)?;
            let tile = &hdl.router.tile;
            if !hdl.instances.is_empty()
                || !tile.build.cells.is_empty()
                || !tile.inputs.is_empty()
                || !tile.outputs.is_empty()
            {
                return Err("apply_layout requires an empty HDL workspace".into());
            }
            *hdl = board;
            ws.dependencies.extend(deps);
            Ok(())
        })?;
    }
    Ok(result)
}

pub(super) fn register(reg: &mut OpRegistry) {
    for apply in [false, true] {
        reg.register(OpSpec{
            name:if apply{"hdl.route_bus"}else{"hdl.plan_bus"},domain:"hdl",mutates:apply,long_running:false,
            summary:if apply{"Route a complete bundle using the same deterministic search as plan_bus."}else{"Preview whole-bus routes, rejecting occupied tracks, new crosstalk and delay or skew overruns."},
            tags:&["bus","route","timing","skew"],args_schema:schema::<Bundle>(),
            ts_sig:"(args: { prefix:string; from:P3[]|{origin:P3;width:number;pitch:number;group_bits:number;group_pitch:number}; to:P3[]|{origin:P3;width:number;pitch:number;group_bits:number;group_pitch:number}; supports?:string[]; slab_separators?:boolean; z_lane?:number; x_stub_out?:number; x_stub_in?:number; span?:number; max_delay_gt?:number; max_skew_gt?:number }): { bits:number; separators:number; max_delay_gt:number; skew_gt:number; delays_gt:number[]; total_repeaters:number; paths:P3[][]; length:number; attempted:number; feasible:number }",
            handler:Arc::new(move|s,w,a|bus(s,w,a,apply))
        });
        reg.register(OpSpec{
            name:if apply{"hdl.apply_layout"}else{"hdl.plan_layout"},domain:"hdl",mutates:apply,long_running:true,
            summary:if apply{"Solve and install a routed multi-workspace layout into an empty HDL board."}else{"Compare four physical floorplans for workspace macros and named buses with optional timing and size limits."},
            tags:&["layout","autoplan","floorplan","macro","bus"],args_schema:schema::<Layout>(),
            ts_sig:"(args: { macros:Array<{name:string;workspace:string;snapshot?:string;group?:number;fixed_origin?:P3;y_offset?:number;mirror_x?:boolean;mirror_z?:boolean}>; buses:Array<{name:string;from:string;to:string;mode?:'direct'|'wire_or'|'auto_cross'|'vertical_control';weight?:number;slice?:P3}>; objective?:'speed'|'compact'|'balanced';max_dims?:P3;max_bus_delay_gt?:number }): {topology:string;placements:Record<string,P3>;dims:P3;blocks:number;max_bus_delay_gt:number;attempted:number;feasible:number;candidates:any[];rejected:string[]}",
            handler:Arc::new(move|s,w,a|layout(s,w,a,apply))
        });
    }
    reg.register(OpSpec{
        name:"hdl.vertical_bus",domain:"hdl",mutates:true,long_running:false,
        summary:"Build matched glass risers and spiral drops. Lanes are [x,z,source_y,destination_y]. Returns entry and exit dust in bit order.",
        tags:&["bus","vertical","glass","spiral","skew"],args_schema:schema::<Vertical>(),
        ts_sig:"(args:{prefix:string;lanes:Array<[number,number,number,number]>;entry_from:string;exit_to:string}): {entries:P3[];exits:P3[];delay_gt:number;skew_gt:number;repeaters:number[]}",
        handler:Arc::new(|s,w,a|{
            let v:Vertical=serde_json::from_value(a.clone()).map_err(|e|e.to_string())?;
            check_span(v.lanes.iter().flat_map(|&(x,z,from,to)|[(x,from,z),(x,to,z)]))?;
            s.with_ws_mut(w,|ws|{
                let t=ensure_hdl(ws)?.router.vertical_bus(&v.prefix,&v.lanes,parse_dir(&v.entry_from)?,parse_dir(&v.exit_to)?).map_err(|e|e.to_string())?;
                Ok(json!({"entries":t.iter().map(|e|e.entry).collect::<Vec<_>>(),"exits":t.iter().map(|e|e.exit).collect::<Vec<_>>(),"delay_gt":t[0].delay_gt,"skew_gt":0,"repeaters":t.iter().map(|e|e.repeaters).collect::<Vec<_>>()}))
            })
        })
    });
}
