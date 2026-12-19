use crate::io_contract::{CellContract, IoType, NetClassRule, PortDirection};
use crate::routing::engine::blocks as rblocks;
use crate::UniversalSchematic;
use std::collections::{BTreeMap, BTreeSet};

/// Position triple, kept plain so the module stays wasm-safe and
/// serde-friendly.
pub type P3 = (i32, i32, i32);

pub(super) fn add(a: P3, b: P3) -> P3 {
    (a.0 + b.0, a.1 + b.1, a.2 + b.2)
}

pub(super) fn scale(a: P3, k: i32) -> P3 {
    (a.0 * k, a.1 * k, a.2 * k)
}

/// A cell's TRUE block extent, min and max corner inclusive.
pub struct CellBounds {
    pub min: P3,
    pub max: P3,
}

/// The cell's real occupied extent — NOT `UniversalSchematic::get_bounding_box`.
///
/// `get_bounding_box()` reports the region's allocated envelope, which for a
/// programmatically built schematic is its growth capacity, not its contents: a
/// 10x18x6 cell built with `set_block_from_string` reports
/// `(0,0,0)..(10,65,65)`. [`transform_pos`] derives the rotation's footprint
/// size from that box, so an over-reported extent flings every ROTATED
/// instance — its blocks, its ports, its halo — tens of blocks away from where
/// the user placed it, while rot_y=0 (where only `min` matters) looks fine.
/// That asymmetry is exactly what "the bus fails as soon as I rotate a cell"
/// looks like from the studio.
///
/// Air is excluded so a padded schematic does not inflate the footprint.
pub(super) fn cell_bounds(sch: &UniversalSchematic) -> CellBounds {
    let mut min: Option<P3> = None;
    let mut max: Option<P3> = None;
    for (bp, bs) in sch.iter_blocks() {
        if crate::universal_schematic::is_air(bs.get_name()) {
            continue;
        }
        let p = (bp.x, bp.y, bp.z);
        min = Some(match min {
            None => p,
            Some(m) => (m.0.min(p.0), m.1.min(p.1), m.2.min(p.2)),
        });
        max = Some(match max {
            None => p,
            Some(m) => (m.0.max(p.0), m.1.max(p.1), m.2.max(p.2)),
        });
    }
    match (min, max) {
        (Some(min), Some(max)) => CellBounds { min, max },
        _ => {
            // An empty cell: fall back to the declared envelope.
            let bb = sch.get_bounding_box();
            CellBounds {
                min: bb.min,
                max: bb.max,
            }
        }
    }
}

/// The single straight run realizing an axis-aligned anchor pair, or `None`
/// when the pair needs a corner (differs on both horizontal axes, or on y).
pub(super) fn axis_run(a: P3, b: P3, width: u8) -> Option<RunInfo> {
    if a.1 != b.1 {
        return None;
    }
    if a.2 == b.2 && a.0 != b.0 {
        return Some(RunInfo {
            along_x: true,
            fixed: a.2,
            y0: a.1,
            from: a.0,
            to: b.0,
            width,
        });
    }
    if a.0 == b.0 && a.2 != b.2 {
        return Some(RunInfo {
            along_x: false,
            fixed: a.0,
            y0: a.1,
            from: a.2,
            to: b.2,
            width,
        });
    }
    None
}


/// A library cell: schematic + resolved contract, stored once and shared by
/// every instance that references it.
#[derive(Clone, Debug)]
pub struct CellDef {
    /// The cell body.
    pub schematic: UniversalSchematic,
    /// The resolved contract (embedded metadata or Insign, see
    /// [`UniversalSchematic::resolve_cell_contract`]).
    pub contract: CellContract,
}

/// One placed instance layer: a cell REFERENCE plus a transform.
#[derive(Clone, Debug)]
pub struct Instance {
    /// Layer name (region `inst:{name}` on flatten).
    pub name: String,
    /// Key into the design's cell library.
    pub cell: String,
    /// Translation applied after rotation.
    pub at: P3,
    /// Y rotation in degrees (0/90/180/270), about the cell's min corner.
    pub rot_y: i32,
    /// Per-port mode overrides. A port absent here is in
    /// [`PortMode::Executor`]; see [`Design::set_port_mode`].
    pub port_modes: BTreeMap<String, PortOverride>,
}

/// How a port presents itself. The two modes are mutually exclusive by
/// physics, not by policy: a lever cannot be driven by redstone, and dust
/// cannot be flipped by a player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortMode {
    /// The shipped hardware (levers/buttons in, lamps out). Drivable by
    /// `CellExecutor`; NOT routable.
    Executor,
    /// Promoted: the hardware is replaced by a driver stub ending in dust.
    /// Routable; no longer hand-drivable.
    Bus,
}

impl PortMode {
    /// `"executor"` / `"bus"`.
    pub fn as_str(self) -> &'static str {
        match self {
            PortMode::Executor => "executor",
            PortMode::Bus => "bus",
        }
    }

    /// Parse `"executor"` / `"bus"`.
    pub fn parse(s: &str) -> Option<PortMode> {
        match s {
            "executor" => Some(PortMode::Executor),
            "bus" => Some(PortMode::Bus),
            _ => None,
        }
    }
}

/// A port's remembered BOTH-FORMS state: the current mode plus the reversible
/// patch that realizes [`PortMode::Bus`].
///
/// The patch is kept even in `Executor` mode so toggling is instant and a UI
/// can say in advance what promoting would change. The cell library itself is
/// never mutated, which is what makes Bus -> Executor a byte-exact undo.
#[derive(Clone, Debug)]
pub struct PortOverride {
    pub mode: PortMode,
    pub patch: crate::design_promote::PortPatch,
}

/// Scanned per-bit hardware capabilities of a port (derived, not declared).
#[derive(Clone, Debug, Default)]
pub struct BitHardware {
    /// The connection cell holds dust: a router may land here.
    pub connectable: bool,
    /// An adjacent lever: the executor can drive this bit (lever position).
    pub lever: Option<P3>,
    /// A lamp supports/neighbours the cell: the bit is human-readable.
    pub lamp: Option<P3>,
}

/// A design port: named typed geometry. The anchor is the bit-0
/// CONNECTION CELL; capabilities are derived by hardware scan and validated
/// loudly at declaration.
#[derive(Clone, Debug)]
pub struct DesignPort {
    pub name: String,
    /// Bit-0 connection cell.
    pub anchor: P3,
    /// Step from bit k to bit k+1.
    pub step: P3,
    /// Logical width in bits (Binary1PerWire in Phase 1: one wire per bit).
    pub width: u8,
    /// Semantic word type (bit order: position order, LSB first).
    pub ty: IoType,
    /// Signal direction as seen from the design.
    pub direction: PortDirection,
    /// Scanned hardware per bit, in bit order.
    pub bits: Vec<BitHardware>,
}

impl DesignPort {
    /// Connection cell of bit `k`.
    pub fn wire(&self, k: u8) -> P3 {
        add(self.anchor, scale(self.step, k as i32))
    }

    /// All connection cells in bit order.
    pub fn wires(&self) -> Vec<P3> {
        (0..self.width).map(|k| self.wire(k)).collect()
    }
}

/// Neighbour scan order of a connection cell (deterministic: the first dust
/// found in this order is the cell's tap).
pub(super) const AROUND: [P3; 6] = [
    (1, 0, 0),
    (-1, 0, 0),
    (0, 0, 1),
    (0, 0, -1),
    (0, 1, 0),
    (0, -1, 0),
];

/// A routing endpoint contributed by a placed instance, named
/// `{instance}.{port}`.
///
/// Instance ports are DERIVED, never declared: the cell's contract port
/// transformed by the instance transform, plus the dust CONNECTION CELLS a
/// bus can actually land on. A cell contract stores *executor-facing*
/// hardware (levers/buttons for its inputs, lamps for its outputs) while a
/// bus terminates on *dust*, so each bit's connection cell is found by
/// hardware scan: the contract position itself when it already holds dust,
/// else the first dust neighbour in [`AROUND`] order.
///
/// A port with no dust tap on every bit is reported `blocked` rather than
/// silently mis-routed — a lever input, for instance, can only ever be
/// driven by the executor, never by a bus.
#[derive(Clone, Debug)]
pub struct InstancePort {
    /// `{instance}.{port}` — the name [`Design::route_bus`] accepts.
    pub name: String,
    pub instance: String,
    pub port: String,
    /// Direction as the CELL sees it: an `Output` drives the fabric, an
    /// `Input` receives from it (the design-facing direction is the flip,
    /// see [`Design::resolve_port`]).
    pub cell_direction: PortDirection,
    pub ty: IoType,
    pub width: u8,
    /// Executor-facing hardware in bit order, transformed.
    pub hardware: Vec<P3>,
    /// Dust connection cells in bit order, when every bit has one.
    pub wires: Option<Vec<P3>>,
    /// Step between consecutive connection cells, when uniform.
    pub step: Option<P3>,
    /// Why a bus cannot terminate here; `None` when it can.
    pub blocked: Option<String>,
}

impl InstancePort {
    /// A bus may terminate on this port.
    pub fn routable(&self) -> bool {
        self.blocked.is_none()
    }

    /// `{"name","instance","port","role","ty","width","hardware","wires",
    ///   "step","routable","blocked"}` — `role` is the CELL-facing
    /// direction (`"output"` drives a bus, `"input"` receives one).
    pub fn to_json(&self) -> String {
        let pos = |ps: &[P3]| {
            let items: Vec<String> = ps
                .iter()
                .map(|p| format!("[{},{},{}]", p.0, p.1, p.2))
                .collect();
            format!("[{}]", items.join(","))
        };
        format!(
            "{{\"name\":{:?},\"instance\":{:?},\"port\":{:?},\"role\":{:?},\"ty\":{},\
             \"width\":{},\"hardware\":{},\"wires\":{},\"step\":{},\"routable\":{},\
             \"blocked\":{}}}",
            self.name,
            self.instance,
            self.port,
            match self.cell_direction {
                PortDirection::Input => "input",
                PortDirection::Output => "output",
            },
            serde_json::to_string(&self.ty).unwrap_or_else(|_| "null".to_string()),
            self.width,
            pos(&self.hardware),
            self.wires.as_ref().map(|w| pos(w)).unwrap_or("null".into()),
            self.step
                .map(|s| format!("[{},{},{}]", s.0, s.1, s.2))
                .unwrap_or("null".into()),
            self.routable(),
            self.blocked
                .as_ref()
                .map(|b| format!("{b:?}"))
                .unwrap_or("null".into()),
        )
    }
}

/// Per-bus material style. The transparent block is used ONLY where a
/// diagonal must survive (the `materials.py` predicate model).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BusStyle {
    /// Solid conductor used for supports, separators and station blocks.
    pub bus_block: String,
    /// Non-conducting sturdy support for in-use diagonals (default glass).
    pub transparent_block: String,
}

impl Default for BusStyle {
    fn default() -> Self {
        BusStyle {
            bus_block: "minecraft:gray_concrete".to_string(),
            transparent_block: "minecraft:glass".to_string(),
        }
    }
}

impl BusStyle {
    /// Loud style validation: the bus block must be a sturdy conductor, the
    /// transparent block a sturdy NON-conductor (the dip's diode law and
    /// diagonal-survival both depend on it).
    pub fn validate(&self) -> Result<(), String> {
        if !rblocks::is_solid_block(&self.bus_block) {
            return Err(format!(
                "bus_block `{}` is not a solid conductor (stone/concrete/lamp family)",
                self.bus_block
            ));
        }
        if !rblocks::is_sturdy_support(&self.transparent_block)
            || rblocks::is_solid_block(&self.transparent_block)
        {
            return Err(format!(
                "transparent_block `{}` must be a sturdy non-conductor (glass family / top slab)",
                self.transparent_block
            ));
        }
        Ok(())
    }
}

/// How a narrower word is placed inside a wider one.
///
/// A width mismatch is a LAYOUT question, not an error: 3 BCD-hundreds bits
/// genuinely fit inside a 4-bit `bcd` input, and which 3 of the 4 they drive is
/// the only thing anyone has to decide.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BusAlign {
    /// Bit 0 to bit 0 — the arithmetic default (a narrow value keeps its
    /// magnitude; the destination's high bits read 0).
    #[default]
    Lsb,
    /// Top bit to top bit: the source is shifted up by the width difference.
    /// This is a MULTIPLY BY 2^(ws-wd), not a reinterpretation — it is what you
    /// want when the two words are fixed-point fields, not integers.
    Msb,
    /// Place the source word `n` positions toward the MSB. Negative shifts
    /// down (and drops the bits that fall off, which needs `truncate`).
    Shift(i32),
}

/// The width-adaptation policy for one bus.
#[derive(Clone, Copy, Debug, Default)]
pub struct WidthAdapt {
    /// Where the source word sits in the destination.
    pub align: BusAlign,
    /// Permit DROPPING source bits that fall outside the destination.
    /// Refused by default: silently losing the high bits of a word is the kind
    /// of thing a router must make you ask for.
    pub truncate: bool,
}

impl WidthAdapt {
    /// LSB-aligned, no truncation — what [`Design::route_bus`] uses.
    pub fn lsb() -> Self {
        Self::default()
    }

    /// MSB-aligned.
    pub fn msb() -> Self {
        WidthAdapt {
            align: BusAlign::Msb,
            truncate: false,
        }
    }

    /// Shifted `n` toward the MSB.
    pub fn shift(n: i32) -> Self {
        WidthAdapt {
            align: BusAlign::Shift(n),
            truncate: false,
        }
    }

    /// The same policy, allowed to drop source bits.
    pub fn truncating(mut self) -> Self {
        self.truncate = true;
        self
    }
}

/// What a bus actually did about a width mismatch: the resolved bit mapping,
/// recorded so LVS pairs the right bits and a UI can show the wiring.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WidthMap {
    /// Driver word width.
    pub driver_width: u8,
    /// Sink word width.
    pub sink_width: u8,
    /// Positions the source is moved toward the MSB: driver bit `i` drives sink
    /// bit `i + shift`.
    pub shift: i32,
    /// First driver bit that is actually connected.
    pub from_bit: u8,
    /// How many bits are connected (the routed stack's width).
    pub bits: u8,
    /// Sink bits nothing drives. Undriven dust IS logical 0 — no hardware is
    /// needed to tie them, which is verified in
    /// `tests/design_width_adapt.rs::an_undriven_promoted_input_reads_zero`.
    pub tied_zero: Vec<u8>,
    /// Driver bits DROPPED (only ever non-empty with `truncate`).
    pub dropped: Vec<u8>,
}

impl WidthMap {
    /// Whether this is the trivial identity (equal widths, nothing to say).
    pub fn is_identity(&self) -> bool {
        self.driver_width == self.sink_width && self.shift == 0 && self.dropped.is_empty()
    }

    /// The sentence to show the user.
    pub fn note(&self, driver: &str, sink: &str) -> String {
        let mut s = format!(
            "{driver}[{}] -> {sink}[{}], {}",
            self.driver_width,
            self.sink_width,
            match self.shift {
                0 => "lsb-aligned".to_string(),
                n if n > 0 => format!("shifted {n} toward the msb"),
                n => format!("shifted {} toward the lsb", -n),
            }
        );
        if !self.tied_zero.is_empty() {
            s.push_str(&format!(
                "; sink bit(s) {} left undriven, which reads 0",
                ranges(&self.tied_zero)
            ));
        }
        if !self.dropped.is_empty() {
            s.push_str(&format!(
                "; driver bit(s) {} TRUNCATED away",
                ranges(&self.dropped)
            ));
        }
        s
    }

    /// `{"driver_width":n,"sink_width":n,"shift":n,"from_bit":n,"bits":n,
    ///   "tied_zero":[..],"dropped":[..],"pairs":[[dbit,sbit],..]}`
    pub fn to_json(&self) -> String {
        let list = |v: &[u8]| -> String {
            v.iter()
                .map(|b| b.to_string())
                .collect::<Vec<_>>()
                .join(",")
        };
        let pairs: Vec<String> = (0..self.bits)
            .map(|k| {
                let d = self.from_bit + k;
                format!("[{},{}]", d, d as i32 + self.shift)
            })
            .collect();
        format!(
            "{{\"driver_width\":{},\"sink_width\":{},\"shift\":{},\"from_bit\":{},\
             \"bits\":{},\"tied_zero\":[{}],\"dropped\":[{}],\"pairs\":[{}]}}",
            self.driver_width,
            self.sink_width,
            self.shift,
            self.from_bit,
            self.bits,
            list(&self.tied_zero),
            list(&self.dropped),
            pairs.join(",")
        )
    }
}

/// Whether two types differ ONLY in width, so a resolved width adaptation makes
/// them compatible. Two integer words of different widths are different
/// `IoType`s by construction, which is exactly the case adaptation exists for;
/// an int and a float, or an int and a string, are not.
pub(super) fn same_type_family(a: &IoType, b: &IoType) -> bool {
    matches!(
        (a, b),
        (IoType::UnsignedInt { .. }, IoType::UnsignedInt { .. })
            | (IoType::SignedInt { .. }, IoType::SignedInt { .. })
            | (IoType::UnsignedInt { .. }, IoType::Boolean)
            | (IoType::Boolean, IoType::UnsignedInt { .. })
    )
}

/// `[0,1,2,5]` as `"0..2, 5"` — a bit list a human can read.
pub(super) fn ranges(bits: &[u8]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < bits.len() {
        let start = bits[i];
        let mut end = start;
        while i + 1 < bits.len() && bits[i + 1] == end + 1 {
            i += 1;
            end = bits[i];
        }
        out.push(if start == end {
            format!("{start}")
        } else {
            format!("{start}..{end}")
        });
        i += 1;
    }
    out.join(", ")
}

/// Resolve a width mismatch into a bit mapping, or say why it cannot be.
pub(super) fn plan_width_map(driver_width: u8, sink_width: u8, adapt: WidthAdapt) -> Result<WidthMap, String> {
    let (wd, ws) = (driver_width as i32, sink_width as i32);
    let shift = match adapt.align {
        BusAlign::Lsb => 0,
        BusAlign::Msb => ws - wd,
        BusAlign::Shift(n) => n,
    };
    // Driver bits whose destination exists.
    let from = 0.max(-shift);
    let to = wd.min(ws - shift);
    if to <= from {
        return Err(format!(
            "a {wd}-bit word shifted {shift} lands entirely outside a {ws}-bit destination, so              there is nothing to connect"
        ));
    }
    let dropped: Vec<u8> = (0..wd)
        .filter(|i| *i < from || *i >= to)
        .map(|i| i as u8)
        .collect();
    if !dropped.is_empty() && !adapt.truncate {
        return Err(format!(
            "connecting a {wd}-bit driver to a {ws}-bit sink shifted {shift} would drop bits {} of the driver word — losing the high bits silently is not something a router should decide, so pass truncate to accept it (or align/shift so it fits)",
            ranges(&dropped)
        ));
    }
    let tied_zero: Vec<u8> = (0..ws)
        .filter(|j| *j < from + shift || *j >= to + shift)
        .map(|j| j as u8)
        .collect();
    Ok(WidthMap {
        driver_width,
        sink_width,
        shift,
        from_bit: from as u8,
        bits: (to - from) as u8,
        tied_zero,
        dropped,
    })
}

/// Per-bus WEIGHTS over the cost vector. A scalar cost is how we ended up
/// benchmarking cell counts on straight runs and declaring victory while the
/// actual route gathered into a bar and fanned out eight lanes: identical
/// length, wildly different quality.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BusCost {
    /// Realized cells.
    pub length: f64,
    /// Worst-bit arrival, in redstone ticks.
    pub delay: f64,
    /// max-min arrival across bits. Matched skew is a real requirement, not a
    /// nicety, so it is its own term rather than folded into delay.
    pub skew: f64,
    /// BUNDLE DISPERSION: how far the N bits stray from travelling together in
    /// their canonical relative arrangement, plus form conversions. This is the
    /// term that catches "gather bar plus eight lanes" at equal length.
    pub coherence: f64,
    /// Occupied volume including clearance — how much of the workspace this
    /// route denies to everything else.
    pub footprint: f64,
}

impl Default for BusCost {
    /// Balanced: length still dominates, but coherence is heavy enough to
    /// reject a sprawling route that happens to tie on cells.
    fn default() -> Self {
        BusCost {
            length: 1.0,
            delay: 4.0,
            skew: 8.0,
            coherence: 6.0,
            footprint: 0.5,
        }
    }
}

impl BusCost {
    /// Minimise cells and volume; tolerate delay.
    pub fn compact() -> Self {
        BusCost {
            length: 2.0,
            delay: 1.0,
            skew: 4.0,
            coherence: 6.0,
            footprint: 2.0,
        }
    }

    /// Minimise arrival and skew; tolerate sprawl.
    pub fn fast() -> Self {
        BusCost {
            length: 0.5,
            delay: 16.0,
            skew: 24.0,
            coherence: 3.0,
            footprint: 0.25,
        }
    }

    /// Weighted total of a measured vector.
    pub fn total(&self, v: &BusCostVector) -> f64 {
        self.length * v.length as f64
            + self.delay * v.delay_rt as f64
            + self.skew * v.skew_rt as f64
            + self.coherence * v.coherence as f64
            + self.footprint * v.footprint as f64
    }
}

/// The MEASURED cost of a realized bus, reported as a vector so a human can see
/// WHY a route was chosen — and so no single dimension can be optimised in
/// isolation again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BusCostVector {
    /// Realized cells.
    pub length: u32,
    /// Worst-bit arrival in redstone ticks.
    pub delay_rt: u32,
    /// max-min arrival across bits.
    pub skew_rt: u32,
    /// Bundle dispersion: summed cross-section area ABOVE the canonical form's,
    /// per slice along the route's principal axis, plus a fixed charge per form
    /// conversion. Zero means the bits travelled together the whole way in
    /// their canonical arrangement — a bus that reads as ONE object.
    pub coherence: u32,
    /// Occupied volume including a one-cell clearance shell.
    pub footprint: u32,
}

impl BusCostVector {
    /// `{"length":n,"delay_rt":n,"skew_rt":n,"coherence":n,"footprint":n}`
    pub fn to_json(&self) -> String {
        format!(
            "{{\"length\":{},\"delay_rt\":{},\"skew_rt\":{},\"coherence\":{},\"footprint\":{}}}",
            self.length, self.delay_rt, self.skew_rt, self.coherence, self.footprint
        )
    }
}

/// A bus-shaped waypoint splitting the bus into independently-routed
/// segments.
#[derive(Clone, Debug)]
pub struct Gate {
    pub name: String,
    /// Bit-0 cell of the gate column.
    pub anchor: P3,
    /// Step between bits (must match the bus form).
    pub step: P3,
}

/// Lifecycle state of a bus layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BusState {
    /// Declared, not yet realized.
    Intended,
    /// Realized; the fragment is committed.
    Routed,
    /// Realization failed; the reason is user-facing. The workspace was
    /// left untouched (atomic realization).
    Failed(String),
}

/// One straight realized run of a bus (crossing detection input for buses
/// routed later).
#[derive(Clone, Debug)]
pub struct RunInfo {
    /// `true`: the run varies along X (fixed z). `false`: along Z (fixed x).
    pub along_x: bool,
    /// The fixed cross-axis coordinate.
    pub fixed: i32,
    /// Bit-0 canonical dust level.
    pub y0: i32,
    /// Start coordinate along the axis (the driver-side anchor).
    pub from: i32,
    /// End coordinate along the axis (the sink-side anchor).
    pub to: i32,
    /// Bus width.
    pub width: u8,
}

impl RunInfo {
    pub(super) fn sign(&self) -> i32 {
        if self.to >= self.from {
            1
        } else {
            -1
        }
    }

    /// Whether `c` lies strictly between the run's anchors with `margin`
    /// cells of slack on each side.
    pub(super) fn strictly_inside(&self, c: i32, margin: i32) -> bool {
        let (lo, hi) = if self.from <= self.to {
            (self.from, self.to)
        } else {
            (self.to, self.from)
        };
        c - lo >= margin && hi - c >= margin
    }
}

/// Which part of a bus a routed [`Segment`] realizes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SegmentKind {
    /// Trunk waypoint pair `i`: `waypoints[i] -> waypoints[i+1]` (driver,
    /// gates, primary sink).
    Trunk(usize),
    /// A branch tying the named extra endpoint (fanout sink, or wired-OR
    /// driver) into the trunk at a dust junction.
    Branch(String),
    /// A FORM ADAPTER for the named port: the row->stack pivot that lets a bus
    /// terminate on a port whose native geometry is a horizontal row.
    ///
    /// It belongs to the BUS, not to the component: promotion is minimal and
    /// in-place (the port keeps its native form), and the adapter is created
    /// and RIPPED with the bus. Owning it in a per-instance promotion patch —
    /// which is where it used to live — left it behind as orphaned geometry
    /// when the bus was ripped.
    Adapter(String),
}

/// One independently-routed piece of a bus: a trunk waypoint pair
/// (straight, or L-shaped through one implicit corner) or a branch.
/// Segments are the rip granularity of the drag APIs: `move_gate` rips
/// exactly the two segments adjacent to the gate.
#[derive(Clone, Debug)]
pub struct Segment {
    pub kind: SegmentKind,
    /// Bit-0 anchor the segment starts from.
    pub a: P3,
    /// Bit-0 anchor the segment ends at.
    pub b: P3,
    /// The straight runs realizing the segment (1, or 2 through a corner).
    pub runs: Vec<RunInfo>,
    /// Cells owned by the segment (subset of the bus fragment).
    pub cells: BTreeSet<P3>,
}

/// A bus layer: endpoints with roles, gates, style, state, and the OWNED
/// voxel fragment.
#[derive(Clone, Debug)]
pub struct BusLayer {
    pub name: String,
    /// Primary driver port name.
    pub driver: String,
    /// Additional drivers — legal only with `merge_or` (wired-OR), realized
    /// as dust-merge joins into the trunk; LVS intent stays ONE net.
    pub extra_drivers: Vec<String>,
    /// `true` when multiple drivers were explicitly declared as a wired-OR
    /// merge (`merge="or"`); multiple drivers without it are rejected.
    pub merge_or: bool,
    /// Sink port names.
    pub sinks: Vec<String>,
    pub gates: Vec<Gate>,
    pub style: BusStyle,
    pub state: BusState,
    /// The owned voxel fragment (block per cell), empty unless `Routed`.
    pub fragment: BTreeMap<P3, String>,
    /// The straight runs realized (crossing detection input; the union of
    /// every segment's runs).
    pub runs: Vec<RunInfo>,
    /// Per-segment realization (rip granularity for the drag APIs). Empty
    /// on documents loaded from formats predating segments — the drag APIs
    /// then fall back to a full reroute.
    pub segments: Vec<Segment>,
    /// The electrical joint columns of the gates, per gate name.
    pub gate_cells: BTreeMap<String, BTreeSet<P3>>,
    /// Optional net-class discipline enforced by [`Design::check`]
    /// (`max_len_rt` delay budget, `y_band` layer assignment).
    pub rule: Option<NetClassRule>,
    /// Ports this bus PROMOTED for itself on the way in, one human-readable
    /// note each (see [`Design::set_auto_promote`]). Non-empty means routing
    /// changed instance hardware, which the studio has to tell the user about —
    /// it is reversible, but it is not nothing.
    pub promotions: Vec<String>,
    /// The resolved bit mapping when the driver and sink widths DIFFER — see
    /// [`WidthMap`]. `None` means the widths matched and every bit pairs with
    /// its own index.
    pub width_map: Option<WidthMap>,
    /// Cost weights this bus is optimised against (compact / fast / balanced).
    pub cost: BusCost,
}

impl BusLayer {
    /// Every driver name, primary first.
    pub fn driver_names(&self) -> Vec<String> {
        let mut v = vec![self.driver.clone()];
        v.extend(self.extra_drivers.iter().cloned());
        v
    }
}

/// What occupies a cell in the design-wide spatial index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Occupant {
    /// The loose block layer (the base schematic).
    Loose,
    /// An instance layer's transformed footprint.
    Instance(String),
    /// A routed bus's owned fragment.
    Bus(String),
}

/// The spatial occupancy index: hard cells (loose blocks, instance
/// footprints, routed bus fragments) plus instance influence halos
/// ([`crate::io_contract::PhysicalContract`] keepouts, or the cell bounds
/// grown by one where a cell declares none). Routing refuses halo cells;
/// the drag APIs use halos to compute the affected bus set.
#[derive(Clone, Debug, Default)]
pub struct OccupancyIndex {
    /// Hard cells: block state + owner.
    pub cells: BTreeMap<P3, (String, Occupant)>,
    /// Influence halo cells -> owning instance name (never hard-occupied).
    pub halos: BTreeMap<P3, String>,
    /// The subset of [`Self::halos`] that is only a PROXY for electrical
    /// interference: the default one-cell dilation a cell gets when its
    /// contract declares no explicit keepouts.
    ///
    /// A designer-declared keepout is intent and stays absolute. This set is
    /// not: it was a scalar stand-in for "something in here might interact
    /// with a bus", and the router now answers that question exactly, with
    /// [`nucleation_routing::transport::interferes`]. An inert stone flank
    /// emits nothing and reads nothing, so a bus may lay dust flush against
    /// it — which the blanket shell forbade, and which was the single largest
    /// exclusion bucket in `tests/design_routability.rs`.
    pub soft_halos: BTreeSet<P3>,
    /// PORT ESCAPE LANES: every vertical-stack port anchor in the design, as
    /// `(bit-0 cell, step, width)`.
    ///
    /// A port on the flank of a solid cell body has exactly ONE column it can
    /// leave along — the other three neighbours are the body itself. Routing
    /// one bus at a time, an early bus that runs down that column strands the
    /// port, and the bus that terminates there later fails with "every
    /// neighbouring column is occupied". That is not an occupancy problem (the
    /// cells really are taken) and no clearance predicate can recover it; it is
    /// an ORDERING problem, and the fix is to make the early bus pay for the
    /// lane so it prefers a detour while one exists. See
    /// [`crate::design_corridor::BusFabric::column_reserved`].
    ///
    /// Only vertical-stack ports (`step` along y) are listed: the corridor
    /// search models a bus as one column per bit-0 cell, so a horizontal ROW
    /// port's escape geometry is a different question this does not answer.
    pub port_lanes: Vec<(P3, P3, u8)>,
}

/// A [`crate::routing::transport::BlockView`] over placed geometry PLUS a bus
/// fragment, so the clearance predicates see the route being judged.
///
/// The fragment shadows the index: a route's own cells are what the mechanism
/// rules must reason about (its supports are the cut cells that sever a foreign
/// diagonal), and the occupancy index does not contain them until the bus is
/// committed.
pub(super) struct FragmentView<'a> {
    pub(super) occ: &'a OccupancyIndex,
    pub(super) frag: &'a BTreeMap<P3, String>,
}

impl crate::routing::transport::BlockView for FragmentView<'_> {
    fn block_at(&self, p: crate::routing::Pos) -> Option<&str> {
        let k = (p.x, p.y, p.z);
        self.frag
            .get(&k)
            .map(|s| s.as_str())
            .or_else(|| self.occ.cells.get(&k).map(|(b, _)| b.as_str()))
    }
}

/// A [`FragmentView`] with one prospective dust/support pair overlaid. Run
/// planning asks about many candidate cells, so this avoids cloning the whole
/// fragment for every bit and offset merely to make the diagonal law see the
/// support that will be stamped with the dust.
pub(super) struct PlannedDustView<'a> {
    pub(super) occ: &'a OccupancyIndex,
    pub(super) frag: &'a BTreeMap<P3, String>,
    pub(super) dust: P3,
    pub(super) support: P3,
    pub(super) support_block: &'a str,
}

impl crate::routing::transport::BlockView for PlannedDustView<'_> {
    fn block_at(&self, p: crate::routing::Pos) -> Option<&str> {
        let k = (p.x, p.y, p.z);
        if k == self.dust {
            return Some(rblocks::DUST);
        }
        self.frag
            .get(&k)
            .map(|s| s.as_str())
            .or_else(|| (k == self.support).then_some(self.support_block))
            .or_else(|| self.occ.cells.get(&k).map(|(b, _)| b.as_str()))
    }
}

/// Can this mechanism carry or read a signal? An inert flank couples to
/// nothing, which is exactly why a bus may lay dust flush against a cell body.
pub(super) fn is_live_mech(m: crate::routing::transport::Mechanism) -> bool {
    use crate::routing::transport::Mechanism as M;
    !matches!(m, M::SolidSupport | M::TransparentSupport | M::Inert)
}

/// Order-independent key for a short between two nets, so the same pair matches
/// whichever way the extractor happened to report it.
pub(super) fn short_key(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_string(), b.to_string())
    } else {
        (b.to_string(), a.to_string())
    }
}

/// Chebyshev distance in cells — the natural metric for "n cells of clearance".
pub(super) fn chebyshev(a: P3, b: P3) -> i32 {
    (a.0 - b.0)
        .abs()
        .max((a.1 - b.1).abs())
        .max((a.2 - b.2).abs())
}

/// The cells whose contents could couple to `p`, out to `extra` cells of
/// additional declared separation.
///
/// At `extra = 0` this is the mechanism reach: the six faces, plus the eight
/// horizontal-with-1y-step offsets that dust's wire connection adds — the
/// DIAGONAL cases, which is where `X02`'s defect lived. Beyond that it is a
/// plain cube, because declared spacing is a distance demand rather than a
/// mechanism relation.
pub(super) fn clearance_scan(p: P3, extra: i32) -> Vec<P3> {
    let mut out = Vec::new();
    if extra <= 0 {
        out.push((p.0, p.1 + 1, p.2));
        out.push((p.0, p.1 - 1, p.2));
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            for dy in [-1, 0, 1] {
                out.push((p.0 + dx, p.1 + dy, p.2 + dz));
            }
        }
        return out;
    }
    let r = extra + 1;
    for dx in -r..=r {
        for dy in -r..=r {
            for dz in -r..=r {
                if (dx, dy, dz) != (0, 0, 0) {
                    out.push((p.0 + dx, p.1 + dy, p.2 + dz));
                }
            }
        }
    }
    out
}

/// One cell a port-mode switch rewrote, with both sides of the change so a UI
/// can say exactly what happened ("removed lever at (19,5,5)").
#[derive(Clone, Debug)]
pub struct PortModeChange {
    /// World position (the instance transform already applied).
    pub at: P3,
    pub from: Option<String>,
    pub to: Option<String>,
}

/// Outcome of [`Design::set_port_mode`].
#[derive(Clone, Debug)]
pub struct PortModeReport {
    /// `{instance}.{port}`.
    pub port: String,
    /// The mode now in effect.
    pub mode: PortMode,
    /// Every cell the switch rewrote, in position order.
    pub changed: Vec<PortModeChange>,
    /// Buses deleted because they terminated on this port.
    pub removed_buses: Vec<String>,
    /// Reroute outcome for buses that merely crossed the changed space.
    pub moves: MoveReport,
    /// The reversible patch, as JSON.
    pub patch_json: String,
    /// One human sentence, ready for a toast.
    pub note: String,
}

impl PortModeReport {
    /// `{"port":..,"mode":..,"note":..,"changed":[{"at":[x,y,z],"from":..,
    ///   "to":..}],"removed_buses":[..],"moves":{..},"patch":{..}}`
    pub fn to_json(&self) -> String {
        let changed: Vec<String> = self
            .changed
            .iter()
            .map(|c| {
                format!(
                    "{{\"at\":[{},{},{}],\"from\":{},\"to\":{}}}",
                    c.at.0,
                    c.at.1,
                    c.at.2,
                    c.from
                        .as_ref()
                        .map(|s| format!("{s:?}"))
                        .unwrap_or("null".into()),
                    c.to.as_ref()
                        .map(|s| format!("{s:?}"))
                        .unwrap_or("null".into()),
                )
            })
            .collect();
        let removed: Vec<String> = self
            .removed_buses
            .iter()
            .map(|n| format!("{n:?}"))
            .collect();
        format!(
            "{{\"port\":{:?},\"mode\":{:?},\"note\":{:?},\"changed\":[{}],\
             \"removed_buses\":[{}],\"moves\":{},\"patch\":{}}}",
            self.port,
            self.mode.as_str(),
            self.note,
            changed.join(","),
            removed.join(","),
            self.moves.to_json(),
            self.patch_json,
        )
    }
}

/// Outcome of a drag ([`Design::move_instance`]): the move itself always
/// succeeds (the document's truth); buses fail VISIBLY, never half-routed.
#[derive(Clone, Debug, Default)]
pub struct MoveReport {
    /// Buses ripped and successfully co-rerouted, in name order.
    pub rerouted: Vec<String>,
    /// Buses left in `FAILED(reason)` after the bounded negotiation.
    pub failed: Vec<(String, String)>,
    /// EVERY bus layer whose realized geometry was rewritten, in name order —
    /// the studio's redraw set. See [`Design::changed_layers_since`] for the
    /// guarantee: it is a superset of `rerouted` + `failed`, because it also
    /// names buses amended INDIRECTLY (a crossing station stamped into a bus
    /// that was never ripped) and buses that were deleted.
    pub changed: Vec<String>,
}

impl MoveReport {
    /// JSON: `{"rerouted": [...], "failed": {name: reason}}`.
    pub fn to_json(&self) -> String {
        let r: Vec<String> = self.rerouted.iter().map(|n| format!("{n:?}")).collect();
        let f: Vec<String> = self
            .failed
            .iter()
            .map(|(n, why)| format!("{n:?}:{why:?}"))
            .collect();
        let c: Vec<String> = self.changed.iter().map(|n| format!("{n:?}")).collect();
        format!(
            "{{\"rerouted\":[{}],\"failed\":{{{}}},\"changed\":[{}]}}",
            r.join(","),
            f.join(","),
            c.join(",")
        )
    }
}

/// Outcome of [`Design::remove_instance`].
#[derive(Clone, Debug)]
pub struct RemoveReport {
    /// Buses deleted because they terminated on the removed instance.
    pub removed_buses: Vec<String>,
    /// Reroute outcome for the buses that merely crossed its space.
    pub moves: MoveReport,
}

impl RemoveReport {
    /// `{"removed_buses":[...],"rerouted":[...],"failed":{...}}`.
    pub fn to_json(&self) -> String {
        let removed: Vec<String> = self
            .removed_buses
            .iter()
            .map(|b| format!("{b:?}"))
            .collect();
        let moves = self.moves.to_json();
        format!(
            "{{\"removed_buses\":[{}],{}",
            removed.join(","),
            &moves[1..]
        )
    }
}

/// Outcome of [`Design::move_gate`].
#[derive(Clone, Debug)]
pub struct GateMoveReport {
    /// The bus state after the move.
    pub state: BusState,
    /// Segments ripped and rerouted (2 for a partial gate drag; the full
    /// segment count when the bus needed a whole-bus reroute).
    pub rerouted_segments: usize,
    /// Every bus layer whose geometry was rewritten — the dragged bus, plus
    /// any bus a crossing amendment touched. See
    /// [`Design::changed_layers_since`].
    pub changed: Vec<String>,
}

/// Outcome of [`Design::check`].
#[derive(Clone, Debug)]
pub struct DesignCheck {
    /// No DRC violations, no LVS opens/shorts/cycles.
    pub clean: bool,
    /// Full JSON report: `{"clean", "drc": [...], "lvs": {...}}`.
    pub json: String,
}

/// Map a position through an instance transform: Y-rotation in quarter
/// turns about the cell bounding box's min corner (the same convention as
/// `Region::rotate_y`), then translation to `at`.
pub(super) fn transform_pos(p: P3, min: P3, max: P3, rot_y: i32, at: P3) -> P3 {
    let mut rel = (p.0 - min.0, p.1 - min.1, p.2 - min.2);
    let mut size = (max.0 - min.0 + 1, max.2 - min.2 + 1); // (sx, sz)
    for _ in 0..(rot_y.rem_euclid(360) / 90) {
        // (rx, rz) -> (sz - 1 - rz, rx); sizes swap.
        rel = (size.1 - 1 - rel.2, rel.1, rel.0);
        size = (size.1, size.0);
    }
    (at.0 + rel.0, at.1 + rel.1, at.2 + rel.2)
}

/// Rotate a block state's orientation properties to match the instance
/// transform.
pub(super) fn transform_state(bs: &crate::BlockState, rot_y: i32) -> crate::BlockState {
    let mut out = bs.clone();
    for _ in 0..(rot_y.rem_euclid(360) / 90) {
        out = crate::transforms::transform_block_state_rotate(&out, crate::transforms::Axis::Y, 90);
    }
    out
}
