//! Custom-hardware-first HDL synthesis and policy enforcement.
//!
//! Instead of letting the default gate/PLA synthesizer emit bloated built-in
//! implementations for blocks like registers, callers register reusable physical
//! tile builders in a [`HardwareLibrary`] and control fallback behavior via
//! [`SynthPolicy`].
//!
//! # Core invariants
//! - **Custom hardware wins first:** Any register bank (`.latch`) or custom
//!   subcircuit (`.subckt` / [`crate::components::Component::custom_instance`])
//!   matching a provider in [`HardwareLibrary`] is lowered directly to its
//!   physical [`Tile`] — the default HDL generator is never invoked for it.
//! - **Fail-fast policy enforcement:** Under [`SynthPolicy::custom_first`]
//!   (the default), `.latch` registers are *never* synthesized by the default
//!   HDL generator; missing a `"register"` provider fails immediately with a
//!   clear diagnostic. Under [`SynthPolicy::custom_only`], combinational
//!   default synthesis is blocked as well.
//! - **Automatic assembly & autobussing:** Resolved custom [`Tile`]s (plus any
//!   permitted combinational glue) are placed and routed together by
//!   [`AutoBoardPlanner`] with 3D crosstalk DRC.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use crate::{
    blif::{parse_blif_hierarchical, Blif, Latch, RawNode},
    components::Component,
    compile_blif,
    pla::{DUST, LEVER_OFF},
    routing::{check_crosstalk, CrosstalkIssue, FLOOR},
    AutoBoardPlanner, BusNetSpec, BusRouteMode, Compiled, HdlError, MacroSpec, PlanObjective,
    PlannedBoard, Tile, Value,
};

/// Controls when the default BLIF/PLA/layout generator is permitted to run
/// versus requiring a custom physical [`HardwareProvider`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthPolicy {
    /// When `true`, `.latch` / registers must be satisfied by a `"register"`
    /// provider in [`HardwareLibrary`]; default register synthesis is refused.
    pub forbid_default_registers: bool,
    /// When `true`, non-trivial `.names` combinational logic is also refused
    /// from running through the default BLIF generator (identity wire aliases
    /// are still resolved without default synthesis).
    pub forbid_default_combinational: bool,
    /// Additional cell/instance kinds explicitly required to use custom hardware.
    pub required_custom: BTreeSet<String>,
}

impl Default for SynthPolicy {
    fn default() -> Self {
        Self::custom_first()
    }
}

impl SynthPolicy {
    /// Recommended default: block default HDL register synthesis so registers
    /// always come from custom hardware, while allowing unmatched combinational
    /// glue logic to synthesize via BLIF.
    pub fn custom_first() -> Self {
        Self {
            forbid_default_registers: true,
            forbid_default_combinational: false,
            required_custom: BTreeSet::new(),
        }
    }

    /// Strict custom-only mode: refuse *all* default HDL generation (registers
    /// and combinational logic). Every functional block must be provided by
    /// [`HardwareLibrary`] and wired by [`AutoBoardPlanner`].
    pub fn custom_only() -> Self {
        Self {
            forbid_default_registers: true,
            forbid_default_combinational: true,
            required_custom: BTreeSet::new(),
        }
    }

    /// Permit default HDL fallback for unmatched cells, while still preferring
    /// custom hardware first whenever a matching provider is registered.
    pub fn allow_default_fallback() -> Self {
        Self {
            forbid_default_registers: false,
            forbid_default_combinational: false,
            required_custom: BTreeSet::new(),
        }
    }

    /// Require a specific cell kind (e.g. `"adder"`, `"mux"`, `"register"`) to
    /// be provided by custom hardware.
    pub fn require_custom(mut self, kind: impl Into<String>) -> Self {
        self.required_custom.insert(kind.into());
        self
    }
}

/// Specification passed to a [`HardwareProvider`] when instantiating a custom
/// physical [`Tile`] for a register bank or `.subckt` macro.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardwareRequest {
    /// Instance name on the assembled board (e.g. `"state"`, `"u_reg0"`).
    pub instance: String,
    /// Tool/cell kind in [`HardwareLibrary`] (e.g. `"register"`, `"mux"`, `"ram"`).
    pub kind: String,
    /// Primary vector bit width (e.g. register width), or max port width.
    pub width: usize,
    /// Required input port widths (`port_name -> bit_width`).
    pub inputs: BTreeMap<String, usize>,
    /// Required output port widths (`port_name -> bit_width`).
    pub outputs: BTreeMap<String, usize>,
    /// Initial state bits (populated for register banks, LSB first).
    pub init: Vec<bool>,
    /// Optional string parameters forwarded from custom instances.
    pub params: BTreeMap<String, String>,
}

/// Pluggable factory that builds a physical [`Tile`] for a [`HardwareRequest`].
pub trait HardwareProvider: Send + Sync {
    /// Generate a physical [`Tile`] whose `inputs` and `outputs` satisfy `req`.
    fn build(&self, req: &HardwareRequest) -> Result<Tile, HdlError>;
}

struct FnProvider<F>(F);

impl<F> HardwareProvider for FnProvider<F>
where
    F: Fn(&HardwareRequest) -> Result<Tile, HdlError> + Send + Sync,
{
    fn build(&self, req: &HardwareRequest) -> Result<Tile, HdlError> {
        (self.0)(req)
    }
}

struct StaticTileProvider(Tile);

impl HardwareProvider for StaticTileProvider {
    fn build(&self, _req: &HardwareRequest) -> Result<Tile, HdlError> {
        Ok(self.0.clone())
    }
}

/// Reusable registry of custom physical hardware providers.
///
/// Starts completely empty — `nucleation-hdl` ships zero hardcoded CPU/FPU
/// circuits. Register your own reusable builders (Rust closures, schematics,
/// previously synthesized [`SynthesizedBoard::tile`]s, or MCP JS generators)
/// under any kind name such as `"register"`, `"mux"`, or `"adder"`.
#[derive(Default, Clone)]
pub struct HardwareLibrary {
    providers: BTreeMap<String, Arc<dyn HardwareProvider>>,
}

impl std::fmt::Debug for HardwareLibrary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HardwareLibrary")
            .field("kinds", &self.providers.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl HardwareLibrary {
    /// Create an empty library with no built-in hardcoded circuits.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a [`HardwareProvider`] under `kind`.
    pub fn register_provider(
        &mut self,
        kind: impl Into<String>,
        provider: impl HardwareProvider + 'static,
    ) -> &mut Self {
        self.providers.insert(kind.into(), Arc::new(provider));
        self
    }

    /// Register a closure-backed custom hardware provider under `kind`.
    pub fn register_fn(
        &mut self,
        kind: impl Into<String>,
        f: impl Fn(&HardwareRequest) -> Result<Tile, HdlError> + Send + Sync + 'static,
    ) -> &mut Self {
        self.register_provider(kind, FnProvider(f))
    }

    /// Register the custom `"register"` provider used to replace default HDL
    /// `.latch` synthesis.
    pub fn register_registers(
        &mut self,
        f: impl Fn(&HardwareRequest) -> Result<Tile, HdlError> + Send + Sync + 'static,
    ) -> &mut Self {
        self.register_fn("register", f)
    }

    /// Register a pre-built reusable [`Tile`] (e.g. from a workspace or another
    /// [`SynthesizedBoard`]) under `kind`.
    pub fn register_tile(&mut self, kind: impl Into<String>, tile: Tile) -> &mut Self {
        self.register_provider(kind, StaticTileProvider(tile))
    }

    /// Whether a provider is registered for `kind`.
    pub fn has(&self, kind: &str) -> bool {
        self.providers.contains_key(kind)
    }

    /// All registered hardware kind names, sorted.
    pub fn kinds(&self) -> Vec<&str> {
        self.providers.keys().map(String::as_str).collect()
    }

    /// Resolve `req` through the matching provider and validate that the
    /// returned [`Tile`] supplies every required input lever and output dust
    /// contact with exact widths.
    pub fn resolve(&self, req: &HardwareRequest) -> Result<Option<Tile>, HdlError> {
        let Some(provider) = self.providers.get(&req.kind) else {
            return Ok(None);
        };
        let tile = provider.build(req)?;
        validate_tile_against_request(&tile, req)?;
        Ok(Some(tile))
    }
}

/// Validate that a provider-built [`Tile`] exposes every required input/output
/// port with matching bit widths and valid physical blocks.
fn validate_tile_against_request(tile: &Tile, req: &HardwareRequest) -> Result<(), HdlError> {
    for (port, &width) in &req.inputs {
        let pins = tile.inputs.get(port).ok_or_else(|| {
            HdlError::Layout(format!(
                "custom hardware {:?} (kind {:?}) is missing required input port {port:?}",
                req.instance, req.kind
            ))
        })?;
        if pins.len() != width {
            return Err(HdlError::Layout(format!(
                "custom hardware {:?} input {port:?} expects {width} bits, provider returned {}",
                req.instance,
                pins.len()
            )));
        }
        for &p in pins {
            let Some(st) = tile.build.cells.get(&p) else {
                return Err(HdlError::Layout(format!(
                    "custom hardware {:?} input {port:?} missing block at {p:?}",
                    req.instance
                )));
            };
            if !st.starts_with("minecraft:lever") {
                return Err(HdlError::Layout(format!(
                    "custom hardware {:?} input {port:?} at {p:?} must be a lever, got {st:?}",
                    req.instance
                )));
            }
        }
    }
    for (port, &width) in &req.outputs {
        let pins = tile.outputs.get(port).ok_or_else(|| {
            HdlError::Layout(format!(
                "custom hardware {:?} (kind {:?}) is missing required output port {port:?}",
                req.instance, req.kind
            ))
        })?;
        if pins.len() != width {
            return Err(HdlError::Layout(format!(
                "custom hardware {:?} output {port:?} expects {width} bits, provider returned {}",
                req.instance,
                pins.len()
            )));
        }
        for &p in pins {
            let Some(st) = tile.build.cells.get(&p) else {
                return Err(HdlError::Layout(format!(
                    "custom hardware {:?} output {port:?} missing block at {p:?}",
                    req.instance
                )));
            };
            if !st.starts_with("minecraft:redstone_wire") {
                return Err(HdlError::Layout(format!(
                    "custom hardware {:?} output {port:?} at {p:?} must be redstone_wire, got {st:?}",
                    req.instance
                )));
            }
        }
    }
    Ok(())
}

/// How one logical block in a design was (or would be) resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CellResolution {
    /// Resolved by a custom [`HardwareProvider`] in [`HardwareLibrary`].
    Custom {
        /// Board instance name.
        instance: String,
        /// Registered hardware kind name.
        kind: String,
        /// Bus width.
        width: usize,
    },
    /// Permitted to fall back to the default BLIF/PLA synthesizer.
    DefaultSynth {
        /// Board instance name.
        instance: String,
        /// Logical category (e.g. `"combinational"`, `"register"`).
        kind: String,
        /// Output bit count or node count.
        width: usize,
    },
    /// Blocked by [`SynthPolicy`] or a missing custom provider.
    Blocked {
        /// Board instance name.
        instance: String,
        /// Required hardware kind.
        kind: String,
        /// Human-readable explanation of why synthesis was refused.
        reason: String,
    },
}

/// Dry-run preflight report showing which cells resolve to custom hardware,
/// which would use default synthesis, and any policy violations.
#[derive(Debug, Clone)]
pub struct SynthAudit {
    /// Per-block resolution decisions.
    pub resolutions: Vec<CellResolution>,
}

impl SynthAudit {
    /// Whether every block is allowed to synthesize without policy violations.
    pub fn is_allowed(&self) -> bool {
        !self
            .resolutions
            .iter()
            .any(|r| matches!(r, CellResolution::Blocked { .. }))
    }

    /// Whether any block would invoke a default HDL generator.
    pub fn uses_default_synthesis(&self) -> bool {
        self.resolutions
            .iter()
            .any(|r| matches!(r, CellResolution::DefaultSynth { .. }))
    }

    /// All blocking reasons, if any.
    pub fn blocked_reasons(&self) -> Vec<&str> {
        self.resolutions
            .iter()
            .filter_map(|r| match r {
                CellResolution::Blocked { reason, .. } => Some(reason.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// Record of a custom hardware instance materialized on the final board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCustom {
    /// Instance name placed on the board.
    pub instance: String,
    /// Registered hardware kind that produced it.
    pub kind: String,
    /// Primary bus width.
    pub width: usize,
    /// Non-air block count of this tile before interconnect routing.
    pub blocks: usize,
}

/// Output of [`BoardSynthesizer`] combining custom hardware tiles, optional
/// synthesized combinational glue, and [`AutoBoardPlanner`] interconnect.
#[derive(Debug, Clone)]
pub struct SynthesizedBoard {
    /// Complete physical [`Tile`] (directly reusable in another
    /// [`HardwareLibrary::register_tile`] for hierarchical composition).
    pub tile: Tile,
    /// Multi-macro [`PlannedBoard`] when `AutoBoardPlanner` assembled 2+ macros.
    pub planned: Option<PlannedBoard>,
    /// Custom hardware instances satisfied via [`HardwareLibrary`].
    pub custom_instances: Vec<ResolvedCustom>,
    /// Names of any blocks that fell back to the default HDL generator
    /// (empty when 100% custom hardware).
    pub default_synthesized: Vec<String>,
    /// 3D crosstalk DRC issues found on the final assembled tile.
    pub drc_issues: Vec<CrosstalkIssue>,
}

/// Custom-hardware-first synthesizer bridging [`HardwareLibrary`],
/// [`SynthPolicy`], optional combinational BLIF glue, and [`AutoBoardPlanner`].
pub struct BoardSynthesizer<'a> {
    library: &'a HardwareLibrary,
    policy: SynthPolicy,
}

impl<'a> BoardSynthesizer<'a> {
    /// Create a synthesizer backed by `library` and governed by `policy`.
    pub fn new(library: &'a HardwareLibrary, policy: SynthPolicy) -> Self {
        Self { library, policy }
    }

    /// Dry-run audit of a BLIF string (flat or hierarchical `.subckt`) without
    /// building any blocks.
    pub fn audit_blif(&self, blif_text: &str) -> Result<SynthAudit, HdlError> {
        let parsed = parse_blif_hierarchical(blif_text)?;
        let ir = lower_blif_to_ir(&parsed)?;
        Ok(self.audit_ir(&ir))
    }

    /// Dry-run audit of a [`Component`] without building any blocks.
    pub fn audit_component(&self, component: &Component) -> Result<SynthAudit, HdlError> {
        let blif_text = component.blif_hierarchical()?;
        self.audit_blif(&blif_text)
    }

    /// Synthesize a BLIF design (flat or hierarchical `.subckt`) enforcing
    /// [`SynthPolicy`], resolving custom hardware from [`HardwareLibrary`],
    /// and autobussing macros with [`AutoBoardPlanner`].
    pub fn synthesize_blif(
        &self,
        blif_text: &str,
        name: &str,
        objective: PlanObjective,
    ) -> Result<SynthesizedBoard, HdlError> {
        let parsed = parse_blif_hierarchical(blif_text)?;
        let ir = lower_blif_to_ir(&parsed)?;
        self.synthesize_ir(blif_text, &parsed, &ir, name, objective)
    }

    fn synthesize_ir(
        &self,
        blif_text: &str,
        parsed: &Blif,
        ir: &LoweredIr,
        name: &str,
        objective: PlanObjective,
    ) -> Result<SynthesizedBoard, HdlError> {
        let audit = self.audit_ir(ir);
        if !audit.is_allowed() {
            return Err(HdlError::Unsupported(audit.blocked_reasons().join("; ")));
        }

        // Fast fallback when allow_default_fallback() is explicitly enabled and
        // there are zero custom subckts and no custom register provider.
        if ir.subckts.is_empty() && !ir.latches.is_empty() && !self.library.has("register") {
            let compiled = compile_blif(blif_text, name)?;
            let tile = compiled_to_tile(&compiled, &parsed.inputs, &parsed.outputs)?;
            let drc_issues = check_crosstalk(&tile);
            return Ok(SynthesizedBoard {
                tile,
                planned: None,
                custom_instances: Vec::new(),
                default_synthesized: vec![name.to_owned()],
                drc_issues,
            });
        }

        // 1. Materialize all custom hardware tiles (subckts + register banks).
        let mut custom_instances = Vec::new();
        let mut macros: Vec<MacroNode> = Vec::new();

        for sub in &ir.subckts {
            let tile = self.library.resolve(&sub.req)?.ok_or_else(|| {
                HdlError::Unsupported(format!(
                    "no custom hardware provider registered for subckt {:?} (instance {:?})",
                    sub.req.kind, sub.req.instance
                ))
            })?;
            custom_instances.push(ResolvedCustom {
                instance: sub.req.instance.clone(),
                kind: sub.req.kind.clone(),
                width: sub.req.width,
                blocks: tile.build.cells.len(),
            });
            macros.push(MacroNode {
                name: sub.req.instance.clone(),
                tile,
                input_nets: sub.input_nets.clone(),
                output_nets: sub.output_nets.clone(),
                group: 0,
            });
        }

        for reg in &ir.register_banks {
            let tile = self.library.resolve(&reg.req)?.ok_or_else(|| {
                HdlError::Unsupported(format!(
                    "no custom \"register\" provider registered for bank {:?}",
                    reg.req.instance
                ))
            })?;
            custom_instances.push(ResolvedCustom {
                instance: reg.req.instance.clone(),
                kind: "register".into(),
                width: reg.req.width,
                blocks: tile.build.cells.len(),
            });
            macros.push(MacroNode {
                name: reg.req.instance.clone(),
                tile,
                input_nets: reg.input_nets.clone(),
                output_nets: reg.output_nets.clone(),
                group: 0,
            });
        }

        // 2. Synthesize any remaining non-alias combinational glue (if present).
        let mut default_synthesized = Vec::new();
        if !ir.comb_nodes.is_empty() {
            let glue_name = format!("{}_comb", sanitize_macro_name(name));
            let (glue_tile, in_nets, out_nets) =
                synthesize_comb_glue(&glue_name, ir)?;
            default_synthesized.push(glue_name.clone());
            macros.push(MacroNode {
                name: glue_name,
                tile: glue_tile,
                input_nets: in_nets,
                output_nets: out_nets,
                group: 0,
            });
        }

        if macros.is_empty() {
            return Err(HdlError::Parse(format!(
                "design {name:?} produced no hardware macros or combinational nodes"
            )));
        }

        // Derive inter-macro bus connections from shared net vectors (after alias resolution).
        let buses = derive_macro_buses(&macros, &ir.aliases)?;

        // 3. Single-macro direct path vs multi-macro AutoBoardPlanner assembly.
        if macros.len() == 1 {
            let only = macros.pop().unwrap();
            let drc_issues = check_crosstalk(&only.tile);
            return Ok(SynthesizedBoard {
                tile: only.tile,
                planned: None,
                custom_instances,
                default_synthesized,
                drc_issues,
            });
        }

        assign_groups(&mut macros, &buses);

        let mut planner = AutoBoardPlanner::new(objective);
        for m in &macros {
            planner.add_macro(MacroSpec::new(&m.name, m.tile.clone()).group(m.group));
        }
        for b in buses {
            planner.add_bus(b);
        }

        let planned = planner.solve()?;
        let tile = planned.tile.clone();
        let drc_issues = planned.drc_issues.clone();

        Ok(SynthesizedBoard {
            tile,
            planned: Some(planned),
            custom_instances,
            default_synthesized,
            drc_issues,
        })
    }

    /// Synthesize a [`Component`] using custom-hardware-first lowering.
    pub fn synthesize_component(
        &self,
        component: &Component,
        objective: PlanObjective,
    ) -> Result<SynthesizedBoard, HdlError> {
        let blif_text = component.blif_hierarchical()?;
        let parsed = parse_blif_hierarchical(&blif_text)?;
        let mut ir = lower_blif_to_ir(&parsed)?;
        // BLIF has no syntax for parameters. Its `.subckt` records keep the
        // order of the component's custom instances.
        for (sub, custom) in ir.subckts.iter_mut().zip(component.custom_instances()) {
            sub.req.params = custom.params.clone();
        }
        self.synthesize_ir(&blif_text, &parsed, &ir, component.name(), objective)
    }

    fn audit_ir(&self, ir: &LoweredIr) -> SynthAudit {
        let mut resolutions = Vec::new();
        for sub in &ir.subckts {
            if self.library.has(&sub.req.kind) {
                resolutions.push(CellResolution::Custom {
                    instance: sub.req.instance.clone(),
                    kind: sub.req.kind.clone(),
                    width: sub.req.width,
                });
            } else {
                resolutions.push(CellResolution::Blocked {
                    instance: sub.req.instance.clone(),
                    kind: sub.req.kind.clone(),
                    reason: format!(
                        "custom subckt {:?} (instance {:?}) has no registered provider in HardwareLibrary",
                        sub.req.kind, sub.req.instance
                    ),
                });
            }
        }
        for reg in &ir.register_banks {
            if self.library.has("register") {
                resolutions.push(CellResolution::Custom {
                    instance: reg.req.instance.clone(),
                    kind: "register".into(),
                    width: reg.req.width,
                });
            } else if self.policy.forbid_default_registers
                || self.policy.required_custom.contains("register")
            {
                resolutions.push(CellResolution::Blocked {
                    instance: reg.req.instance.clone(),
                    kind: "register".into(),
                    reason: format!(
                        "default HDL register synthesis is disabled by SynthPolicy for bank {:?} ({} bits); register a custom \"register\" provider in HardwareLibrary",
                        reg.req.instance, reg.req.width
                    ),
                });
            } else {
                resolutions.push(CellResolution::DefaultSynth {
                    instance: reg.req.instance.clone(),
                    kind: "register".into(),
                    width: reg.req.width,
                });
            }
        }
        if !ir.comb_nodes.is_empty() {
            if self.policy.forbid_default_combinational
                || self.policy.required_custom.contains("combinational")
            {
                resolutions.push(CellResolution::Blocked {
                    instance: "comb_glue".into(),
                    kind: "combinational".into(),
                    reason: format!(
                        "default combinational synthesis is disabled by SynthPolicy ({} .names nodes require custom hardware)",
                        ir.comb_nodes.len()
                    ),
                });
            } else {
                resolutions.push(CellResolution::DefaultSynth {
                    instance: "comb_glue".into(),
                    kind: "combinational".into(),
                    width: ir.comb_outputs.len(),
                });
            }
        }
        SynthAudit { resolutions }
    }
}

// ---------------------------------------------------------------------------
// Internal IR & lowering helpers
// ---------------------------------------------------------------------------

struct LoweredMacro {
    req: HardwareRequest,
    input_nets: BTreeMap<String, Vec<String>>,
    output_nets: BTreeMap<String, Vec<String>>,
}

struct LoweredIr {
    subckts: Vec<LoweredMacro>,
    register_banks: Vec<LoweredMacro>,
    latches: Vec<Latch>,
    comb_nodes: Vec<(String, RawNode)>,
    comb_inputs: Vec<String>,
    comb_outputs: Vec<String>,
    /// Map of alias output net -> canonical driver net (for 1-input identity
    /// `.names`). Chains are already resolved, so no value is itself a key.
    aliases: HashMap<String, String>,
}

struct MacroNode {
    name: String,
    tile: Tile,
    input_nets: BTreeMap<String, Vec<String>>,
    output_nets: BTreeMap<String, Vec<String>>,
    group: u32,
}

fn split_bus_net(net: &str) -> (&str, Option<usize>) {
    if let Some(rest) = net.strip_suffix(']') {
        if let Some((base, idx)) = rest.rsplit_once('[') {
            if let Ok(bit) = idx.parse::<usize>() {
                return (base, Some(bit));
            }
        }
    }
    (net, None)
}

fn sanitize_macro_name(raw: &str) -> String {
    let mut s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() {
        s.push('m');
    }
    s
}

fn is_identity_buffer(node: &RawNode) -> Option<&str> {
    if node.inputs.len() == 1 && node.rows.len() == 1 && node.rows[0] == ("1".into(), "1".into()) {
        Some(node.inputs[0].as_str())
    } else {
        None
    }
}

fn canonical_net<'a>(net: &'a str, aliases: &'a HashMap<String, String>) -> &'a str {
    aliases.get(net).map_or(net, String::as_str)
}

/// Point every alias straight at the net that drives its chain.
fn resolve_aliases(
    order: &[(String, RawNode)],
    direct: &HashMap<String, String>,
) -> Result<HashMap<String, String>, HdlError> {
    let mut resolved: HashMap<String, String> = HashMap::new();
    for (start, _) in order {
        let mut chain: Vec<&String> = Vec::new();
        let mut seen: BTreeSet<&String> = BTreeSet::new();
        let mut net = start;
        while let (None, Some(prev)) = (resolved.get(net), direct.get(net)) {
            if !seen.insert(net) {
                return Err(HdlError::Parse(format!("combinational loop through {net}")));
            }
            chain.push(net);
            net = prev;
        }
        let root = canonical_net(net, &resolved).to_owned();
        for alias in chain {
            resolved.insert(alias.clone(), root.clone());
        }
    }
    Ok(resolved)
}

fn lower_blif_to_ir(blif: &Blif) -> Result<LoweredIr, HdlError> {
    // 1. Separate pure 1-input identity aliases from real combinational `.names` nodes.
    let mut aliases: HashMap<String, String> = HashMap::new();
    let mut comb_nodes: Vec<(String, RawNode)> = Vec::new();
    for (out, node) in &blif.nodes {
        if let Some(src) = is_identity_buffer(node) {
            aliases.insert(out.clone(), src.to_owned());
        } else {
            comb_nodes.push((out.clone(), node.clone()));
        }
    }

    let aliases = resolve_aliases(&blif.nodes, &aliases)?;

    // Nets known to be driven outside `.subckt` outputs: primary inputs, latch Qs, non-alias `.names`.
    let mut externally_driven: BTreeSet<String> = blif.inputs.iter().cloned().collect();
    for l in &blif.latches {
        externally_driven.insert(l.output.clone());
    }
    for (out, _) in &comb_nodes {
        externally_driven.insert(out.clone());
    }

    // 2. Lower `.subckt` records into bus-grouped `LoweredMacro`s.
    let mut used_names: BTreeSet<String> = BTreeSet::new();
    let mut subckts: Vec<LoweredMacro> = Vec::new();
    let mut subckt_driven: BTreeSet<String> = BTreeSet::new();

    for (idx, sub) in blif.subckts.iter().enumerate() {
        let mut grouped: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
        for (formal, actual) in &sub.connections {
            let (base, bit) = split_bus_net(formal);
            grouped
                .entry(base.to_owned())
                .or_default()
                .push((bit.unwrap_or(0), actual.clone()));
        }
        for vec in grouped.values_mut() {
            vec.sort_by_key(|(b, _)| *b);
        }

        // Infer direction for each port bus: if its actual nets are NOT driven by
        // primary inputs / latches / comb / earlier subckts, it is an output of this subckt.
        let mut input_nets: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut output_nets: BTreeMap<String, Vec<String>> = BTreeMap::new();

        for (port, pairs) in grouped {
            let actuals: Vec<String> = pairs.into_iter().map(|(_, n)| n).collect();
            let driven = |n: &&String| {
                let c = canonical_net(n, &aliases);
                externally_driven.contains(c) || subckt_driven.contains(c)
            };
            // Either an input bit has no driver or an output bit has two.
            if let (Some(on), Some(off)) = (
                actuals.iter().find(driven),
                actuals.iter().find(|n| !driven(n)),
            ) {
                return Err(HdlError::Parse(format!(
                    "port {port} of .subckt {} mixes the driven net {on} with the undriven net {off}",
                    sub.model
                )));
            }
            if actuals.iter().all(|n| driven(&n)) {
                input_nets.insert(port, actuals);
            } else {
                for n in &actuals {
                    subckt_driven.insert(n.clone());
                }
                output_nets.insert(port, actuals);
            }
        }

        // Instance name: derive from output net prefix if hierarchical (e.g. `u0.y[0]` -> `u0`),
        // otherwise `<model>_<idx>`.
        let base_inst = output_nets
            .values()
            .flatten()
            .next()
            .and_then(|n| n.split_once('.').map(|(p, _)| p))
            .map(sanitize_macro_name)
            .unwrap_or_else(|| format!("{}_{idx}", sanitize_macro_name(&sub.model)));
        let inst = unique_name(&base_inst, &mut used_names);

        let inputs: BTreeMap<String, usize> =
            input_nets.iter().map(|(k, v)| (k.clone(), v.len())).collect();
        let outputs: BTreeMap<String, usize> =
            output_nets.iter().map(|(k, v)| (k.clone(), v.len())).collect();
        let width = outputs
            .values()
            .chain(inputs.values())
            .copied()
            .max()
            .unwrap_or(0);

        subckts.push(LoweredMacro {
            req: HardwareRequest {
                instance: inst,
                kind: sub.model.clone(),
                width,
                inputs,
                outputs,
                init: Vec::new(),
                params: BTreeMap::new(),
            },
            input_nets,
            output_nets,
        });
    }

    // Every remaining reader needs a driver. Without this check an undriven
    // net would turn into an unlabelled input lever or a missing output.
    let latch_reads = blif.latches.iter().flat_map(|l| {
        let clock = l.control.iter().map(move |c| (c, &l.output));
        std::iter::once((&l.input, &l.output)).chain(clock)
    });
    let node_reads = blif
        .nodes
        .iter()
        .flat_map(|(out, node)| node.inputs.iter().map(move |i| (i, out)));
    for (net, reader) in blif
        .outputs
        .iter()
        .map(|po| (po, po))
        .chain(node_reads)
        .chain(latch_reads)
    {
        let c = canonical_net(net, &aliases);
        if !externally_driven.contains(c) && !subckt_driven.contains(c) {
            return Err(HdlError::Unsupported(format!("undriven net {c} feeding {reader}")));
        }
    }

    // 3. Group `.latch`es into bus-level `"register"` banks keyed by `(bus_prefix, clock_net)`.
    let mut reg_groups: BTreeMap<(String, Option<String>), Vec<(usize, &Latch)>> = BTreeMap::new();
    for latch in &blif.latches {
        let (base, bit) = split_bus_net(&latch.output);
        reg_groups
            .entry((base.to_owned(), latch.control.clone()))
            .or_default()
            .push((bit.unwrap_or(0), latch));
    }

    let mut register_banks = Vec::new();
    for ((base, clk), mut entries) in reg_groups {
        entries.sort_by_key(|(b, _)| *b);
        let width = entries.len();
        let inst = unique_name(&format!("reg_{}", sanitize_macro_name(&base)), &mut used_names);
        let d_nets: Vec<String> = entries.iter().map(|(_, l)| l.input.clone()).collect();
        let q_nets: Vec<String> = entries.iter().map(|(_, l)| l.output.clone()).collect();
        let init: Vec<bool> = entries.iter().map(|(_, l)| l.init_bit() != 0).collect();

        let mut input_nets = BTreeMap::new();
        let mut inputs = BTreeMap::new();
        input_nets.insert("d".into(), d_nets);
        inputs.insert("d".into(), width);
        if let Some(clk_net) = clk {
            input_nets.insert("clk".into(), vec![clk_net]);
            inputs.insert("clk".into(), 1);
        }

        let mut output_nets = BTreeMap::new();
        let mut outputs = BTreeMap::new();
        output_nets.insert("q".into(), q_nets);
        outputs.insert("q".into(), width);

        register_banks.push(LoweredMacro {
            req: HardwareRequest {
                instance: inst,
                kind: "register".into(),
                width,
                inputs,
                outputs,
                init,
                params: BTreeMap::new(),
            },
            input_nets,
            output_nets,
        });
    }

    // 4. Compute exact boundary inputs/outputs of the remaining combinational `.names` slice.
    let mut comb_inputs_set: BTreeSet<String> = BTreeSet::new();
    let comb_defined: BTreeSet<String> = comb_nodes.iter().map(|(o, _)| o.clone()).collect();
    for (_, node) in &comb_nodes {
        for inp in &node.inputs {
            let c = canonical_net(inp, &aliases).to_owned();
            if !comb_defined.contains(&c) {
                comb_inputs_set.insert(c);
            }
        }
    }

    // Any combinational node output that feeds a primary output, latch D or clock, or subckt input
    // becomes an output of the combinational glue macro.
    let mut needed_comb_outs: BTreeSet<String> = BTreeSet::new();
    for po in &blif.outputs {
        let c = canonical_net(po, &aliases);
        if comb_defined.contains(c) {
            needed_comb_outs.insert(c.to_owned());
        }
    }
    for net in blif.latches.iter().flat_map(|l| std::iter::once(&l.input).chain(&l.control)) {
        let c = canonical_net(net, &aliases);
        if comb_defined.contains(c) {
            needed_comb_outs.insert(c.to_owned());
        }
    }
    for sub in &subckts {
        for nets in sub.input_nets.values() {
            for n in nets {
                let c = canonical_net(n, &aliases);
                if comb_defined.contains(c) {
                    needed_comb_outs.insert(c.to_owned());
                }
            }
        }
    }

    // Keep comb_outputs in original node order.
    let comb_outputs: Vec<String> = comb_nodes
        .iter()
        .map(|(o, _)| o.clone())
        .filter(|o| needed_comb_outs.contains(o))
        .collect();
    let comb_inputs: Vec<String> = comb_inputs_set.into_iter().collect();

    Ok(LoweredIr {
        subckts,
        register_banks,
        latches: blif.latches.clone(),
        comb_nodes,
        comb_inputs,
        comb_outputs,
        aliases,
    })
}

fn unique_name(base: &str, used: &mut BTreeSet<String>) -> String {
    if used.insert(base.to_owned()) {
        return base.to_owned();
    }
    for n in 1.. {
        let cand = format!("{base}_{n}");
        if used.insert(cand.clone()) {
            return cand;
        }
    }
    unreachable!()
}

/// Compile a pure combinational `.names` glue partition (zero `.latch`es) into a [`Tile`].
fn synthesize_comb_glue(
    name: &str,
    ir: &LoweredIr,
) -> Result<(Tile, BTreeMap<String, Vec<String>>, BTreeMap<String, Vec<String>>), HdlError> {
    let (nodes, inputs, outputs) = (&ir.comb_nodes, &ir.comb_inputs, &ir.comb_outputs);
    let mut text = format!(".model {name}\n.inputs");
    for inp in inputs {
        text.push(' ');
        text.push_str(inp);
    }
    text.push_str("\n.outputs");
    for out in outputs {
        text.push(' ');
        text.push_str(out);
    }
    text.push('\n');
    // The boundary lists canonical nets, so define the aliases that are read.
    let read: BTreeSet<&String> = nodes.iter().flat_map(|(_, node)| &node.inputs).collect();
    for alias in read {
        if let Some(net) = ir.aliases.get(alias) {
            text.push_str(&format!(".names {net} {alias}\n1 1\n"));
        }
    }
    for (out, node) in nodes {
        text.push_str(".names");
        for inp in &node.inputs {
            text.push(' ');
            text.push_str(inp);
        }
        text.push(' ');
        text.push_str(out);
        text.push('\n');
        for (pat, bit) in &node.rows {
            if pat.is_empty() {
                text.push_str(bit);
            } else {
                text.push_str(pat);
                text.push(' ');
                text.push_str(bit);
            }
            text.push('\n');
        }
    }
    text.push_str(".end\n");

    let compiled = compile_blif(&text, name)?;
    let tile = compiled_to_tile(&compiled, inputs, outputs)?;

    let input_nets = group_nets_by_bus(inputs);
    let output_nets = group_nets_by_bus(outputs);
    Ok((tile, input_nets, output_nets))
}

fn group_nets_by_bus(nets: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut grouped: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
    for net in nets {
        let (base, bit) = split_bus_net(net);
        grouped
            .entry(sanitize_macro_name(base))
            .or_default()
            .push((bit.unwrap_or(0), net.clone()));
    }
    grouped
        .into_iter()
        .map(|(k, mut v)| {
            v.sort_by_key(|(b, _)| *b);
            (k, v.into_iter().map(|(_, n)| n).collect())
        })
        .collect()
}

/// Convert a [`Compiled`] PLA/layout build into a [`Tile`] with grouped bus contacts.
fn compiled_to_tile(
    compiled: &Compiled,
    raw_inputs: &[String],
    raw_outputs: &[String],
) -> Result<Tile, HdlError> {
    let mut tile = Tile {
        build: compiled.build.clone(),
        inputs: BTreeMap::new(),
        outputs: BTreeMap::new(),
    };

    let lever_by_pi: HashMap<&str, (i32, i32, i32)> = compiled
        .inputs
        .iter()
        .zip(compiled.levers.iter())
        .map(|(pi, (_, pos))| (pi.as_str(), *pos))
        .collect();

    for (bus, nets) in group_nets_by_bus(raw_inputs) {
        let mut pts = Vec::with_capacity(nets.len());
        for net in &nets {
            if let Some(&pos) = lever_by_pi.get(net.as_str()) {
                pts.push(pos);
            }
        }
        if pts.len() == nets.len() && !pts.is_empty() {
            tile.inputs.insert(bus, pts);
        }
    }

    let out_val: HashMap<&str, &Value> = compiled
        .outputs
        .iter()
        .map(|(po, v)| (po.as_str(), v))
        .collect();

    // Place constant outputs neatly beside the build if any folded to Const(0/1).
    let (lo, hi) = if tile.build.cells.is_empty() {
        ((0, 0, 0), (0, 0, 0))
    } else {
        tile.build.bounds()
    };
    let mut const_y = lo.1.max(0);
    let mut below = 0;

    for (bus, nets) in group_nets_by_bus(raw_outputs) {
        let mut pts = Vec::with_capacity(nets.len());
        for net in &nets {
            match out_val.get(net.as_str()) {
                Some(Value::Vid(vid)) => {
                    let pos = *compiled.probes.get(vid).ok_or_else(|| {
                        HdlError::Layout(format!("missing output probe for {net} ({vid})"))
                    })?;
                    pts.push(pos);
                }
                Some(Value::Const(bit)) => {
                    let x = hi.0 + 4;
                    // A torch powers the block above it, which would switch
                    // off a second torch standing there.
                    const_y += i32::from(below == 1 && *bit == 1);
                    let y = const_y;
                    let z = lo.2;
                    const_y += 2;
                    below = *bit;
                    tile.build.force(x, y - 1, z, FLOOR);
                    if *bit == 1 {
                        tile.build.force(x - 1, y - 1, z, FLOOR);
                        tile.build
                            .force(x - 1, y, z, "minecraft:redstone_torch[lit=true]");
                    } else {
                        tile.build.force(x - 1, y - 1, z, FLOOR);
                        tile.build.force(x - 1, y, z, LEVER_OFF);
                    }
                    tile.build.force(x, y, z, DUST);
                    tile.build.labels.insert((x, y, z), net.clone());
                    pts.push((x, y, z));
                }
                None => {}
            }
        }
        if pts.len() == nets.len() && !pts.is_empty() {
            tile.outputs.insert(bus, pts);
        }
    }

    Ok(tile)
}

/// Match producer macro output buses to consumer macro input buses via canonical net names.
/// The planner connects whole buses. An input that reads macro outputs in any
/// other arrangement is an error, since it would stay an unconnected lever.
fn derive_macro_buses(
    macros: &[MacroNode],
    aliases: &HashMap<String, String>,
) -> Result<Vec<BusNetSpec>, HdlError> {
    // Map canonical net sequence -> (macro_idx, output_port_name).
    let mut drivers: HashMap<Vec<String>, (usize, String)> = HashMap::new();
    let mut driven: BTreeSet<String> = BTreeSet::new();
    for (mi, m) in macros.iter().enumerate() {
        for (port, nets) in &m.output_nets {
            let key: Vec<String> = nets
                .iter()
                .map(|n| canonical_net(n, aliases).to_owned())
                .collect();
            driven.extend(key.iter().cloned());
            drivers.insert(key, (mi, port.clone()));
        }
    }

    let mut buses = Vec::new();
    let mut seen_dest: BTreeSet<(usize, String)> = BTreeSet::new();
    let mut bus_idx = 0usize;

    for (dst_i, dst) in macros.iter().enumerate() {
        for (in_port, nets) in &dst.input_nets {
            let key: Vec<String> = nets
                .iter()
                .map(|n| canonical_net(n, aliases).to_owned())
                .collect();
            let (src_i, out_port) = match drivers.get(&key) {
                Some(driver) if driver.0 != dst_i => driver,
                None if !key.iter().any(|net| driven.contains(net)) => continue,
                _ => {
                    return Err(HdlError::Unsupported(format!(
                        "input {}.{in_port} cannot be wired: nets [{}] are not one whole output bus of another macro",
                        dst.name,
                        key.join(" ")
                    )))
                }
            };
            let src = &macros[*src_i];
            let src_pts = src.tile.outputs.get(out_port);
            let dst_pts = dst.tile.inputs.get(in_port);
            let mode = if !seen_dest.insert((dst_i, in_port.clone())) {
                BusRouteMode::WireOr
            } else if nets.len() == 1
                && src_pts
                    .zip(dst_pts)
                    .is_some_and(|(s, d)| (s[0].1 - d[0].1).abs() >= 2)
            {
                BusRouteMode::VerticalControl
            } else if *src_i > dst_i {
                BusRouteMode::AutoCross
            } else {
                BusRouteMode::DirectChannel
            };

            let bus_name = format!("b{bus_idx}_{}_{}", src.name, dst.name);
            bus_idx += 1;
            buses.push(
                BusNetSpec::new(bus_name, &src.name, out_port, &dst.name, in_port)
                    .weight(nets.len().clamp(1, 8) as u32)
                    .mode(mode),
            );
        }
    }

    Ok(buses)
}

/// Assign clean topological `group` ranks to macros so feed-forward pipelines flow West->East.
fn assign_groups(macros: &mut [MacroNode], buses: &[BusNetSpec]) {
    let idx: HashMap<&str, usize> = macros
        .iter()
        .enumerate()
        .map(|(i, m)| (m.name.as_str(), i))
        .collect();
    let mut groups = vec![0u32; macros.len()];
    for _ in 0..macros.len() {
        let mut changed = false;
        for b in buses {
            if b.mode == BusRouteMode::AutoCross {
                continue;
            }
            if let (Some(&s), Some(&d)) = (idx.get(b.from_inst.as_str()), idx.get(b.to_inst.as_str())) {
                if groups[d] <= groups[s] {
                    groups[d] = groups[s] + 1;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    for (m, g) in macros.iter_mut().zip(groups) {
        m.group = g;
    }
}
