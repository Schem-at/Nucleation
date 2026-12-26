//! The redstone `Fabric`: move generation, design-rule legality, pre-flight
//! diagnostics, and a compiled spatial cache for high-speed weighted A*.
//!
//! Every rule below was paid for by a real in-sim bug (see the table in
//! `ROUTING_CRATE_DESIGN.md`); each has a regression test naming its
//! provenance in `tests/rules.rs`.

use crate::blockpedia::physics::descriptor;
use crate::blocks;
use crate::budget::SignalBudget;
use crate::nets;
use crate::region::RoutingRegion;
use crate::via::{ViaKind, ViaRegistry};
use crate::workspace::Workspace;
use pnr_core::fabric::{Budget, Candidate, Fabric, RouteCtx, State};
use pnr_core::{Aabb, Pos};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::hash::{BuildHasherDefault, Hasher};

/// The 4 horizontal step directions, in the prototype's order.
pub const H_MOVES: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

/// Per-net routing identity: the net's own label plus friendly labels the
/// route may touch or reuse (multi-terminal joins need the target net to be
/// friendly, and alias-aware checking mirrors this).
#[derive(Clone, Debug)]
pub struct NetSpec {
    /// The label routed cells are tagged with.
    pub label: String,
    /// Additional labels that are electrically the same net.
    pub friendly: BTreeSet<String>,
}

impl NetSpec {
    /// A net with no extra friendly labels.
    pub fn new(label: &str) -> Self {
        NetSpec {
            label: label.to_string(),
            friendly: BTreeSet::new(),
        }
    }

    /// The full accept-set: `friendly ∪ {label}`.
    pub fn ok_labels(&self) -> BTreeSet<String> {
        let mut ok = self.friendly.clone();
        ok.insert(self.label.clone());
        ok
    }
}

/// Path memory: consecutive-stair count + previous stair direction. This is
/// the state the switchback ban and the stair cap live in.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct StairMem {
    /// Consecutive stairs taken to reach this cell.
    pub chain: u8,
    /// Horizontal direction of the previous stair, if the previous move
    /// was a stair.
    pub prev: Option<(i32, i32)>,
}

/// A routed move, recorded per path step and consumed by the emitter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RMove {
    /// Horizontal step (dust + support).
    H,
    /// Stair up (dy = +1 with the horizontal step).
    Up,
    /// Stair down.
    Down,
    /// Via climb: template `via` in horizontal direction `(dx, dz)`.
    Climb {
        /// X direction of the climb.
        dx: i32,
        /// Z direction of the climb.
        dz: i32,
        /// Via-template id in the registry.
        via: usize,
    },
}

/// The redstone fabric: a read-only view of the workspace plus routing
/// configuration. Implements `pnr_core::Fabric`.
pub struct RedstoneFabric<'a> {
    /// The build being routed through.
    pub ws: &'a Workspace,
    /// Net table; `RouteCtx::net` indexes it.
    pub nets: &'a [NetSpec],
    /// Footprint bounds: cells must not route outside them (cells routing
    /// outside their own footprint stole the composer's port space).
    pub bounds: Option<Aabb>,
    /// Optional include/exclude region constraints.
    pub region: Option<&'a RoutingRegion>,
    /// The signal budget (stair cap, refresh interval).
    pub budget: SignalBudget,
    /// Vertical via templates.
    pub vias: &'a ViaRegistry,
}

impl<'a> RedstoneFabric<'a> {
    fn in_bounds(&self, p: Pos) -> bool {
        self.bounds.is_none_or(|b| b.contains(p)) && self.region.is_none_or(|r| r.contains(p))
    }

    /// Design rules for placing (or reusing) a dust cell at `p` for a net
    /// accepting `ok` labels.
    ///
    /// Supports both solid conductors AND sturdy transparent supports (glass,
    /// stained glass, glowstone, top-half slabs, upside-down stairs); vanilla
    /// downhill-diode rules for transparent supports are enforced on `RMove::Down`.
    pub fn dust_ok(&self, p: Pos, ok: &BTreeSet<String>) -> bool {
        let cells = self.ws.cells();
        if cells.contains_key(&p) {
            // Reuse own net only: the occupied cell must carry a friendly
            // label (foreign dust, stone, anything else: illegal).
            return self.ws.label(p).is_some_and(|l| ok.contains(l));
        }
        let sup = p.offset(0, -1, 0);
        match cells.get(&sup) {
            Some(_) if !self.ws.sturdy_at(sup) => return false, // non-sturdy support below
            Some(_) => {}
            None => {
                // Support will be placed. RULE: a support may not cap
                // diagonal-using dust — a block above dust cuts that dust's
                // up-diagonals, changing someone else's circuit. A flat-run
                // dust caps harmlessly (which is what makes y+1 bridges
                // over existing lanes legal).
                let below = p.offset(0, -2, 0);
                if cells.get(&below).is_some_and(|b| blocks::is_dust(b)) {
                    for q in nets::neighbours(cells, below) {
                        if q.y != below.y {
                            return false;
                        }
                    }
                }
            }
        }
        // Electrical clearance: ask who a dust at `p` would touch.
        // Exact-label match only: "sig#13" (a pre-gate collector) is a
        // DIFFERENT electrical net from "sig" — touching it is a short.
        for q in nets::neighbours(cells, p) {
            if let Some(lab) = self.ws.label(q) {
                if !ok.contains(lab) {
                    return false;
                }
            }
        }
        true
    }

    /// Pre-flight diagnostic explaining *why* a dust pin at `p` is legal or
    /// illegal. Runs in O(1) before A* so blocked endpoints report actionable
    /// errors in `<1ms`.
    pub fn diagnose_dust(&self, p: Pos, ok: &BTreeSet<String>) -> Result<(), String> {
        if let Some(b) = self.bounds {
            if !b.contains(p) {
                return Err(format!(
                    "outside routing bounds ({},{},{})..({},{},{}) — increase margin",
                    b.min.x, b.min.y, b.min.z, b.max.x, b.max.y, b.max.z
                ));
            }
        }
        if let Some(r) = self.region {
            if !r.contains(p) {
                return Err("outside allowed routing region".to_string());
            }
        }
        let cells = self.ws.cells();
        if let Some(existing) = cells.get(&p) {
            if self.ws.label(p).is_some_and(|l| ok.contains(l)) {
                return Ok(());
            }
            if blocks::is_dust(existing) {
                if let Some(lab) = self.ws.label(p) {
                    return Err(format!("occupied by net '{lab}' redstone wire"));
                }
                return Err("occupied by unlabeled redstone wire".to_string());
            }
            return Err(format!("blocked by {existing}"));
        }
        let sup = p.offset(0, -1, 0);
        match cells.get(&sup) {
            Some(below_blk) if !self.ws.sturdy_at(sup) => {
                return Err(format!(
                    "cannot place redstone dust on {below_blk} at ({},{},{}) (not a sturdy top-face support)",
                    sup.x, sup.y, sup.z
                ));
            }
            Some(_) => {}
            None => {
                let below = p.offset(0, -2, 0);
                if cells.get(&below).is_some_and(|b| blocks::is_dust(b)) {
                    for q in nets::neighbours(cells, below) {
                        if q.y != below.y {
                            return Err(format!(
                                "placing support at ({},{},{}) would cut diagonal wire at ({},{},{})",
                                sup.x, sup.y, sup.z, below.x, below.y, below.z
                            ));
                        }
                    }
                }
            }
        }
        for q in nets::neighbours(cells, p) {
            if let Some(lab) = self.ws.label(q) {
                if !ok.contains(lab) {
                    return Err(format!(
                        "electrically adjacent to net '{lab}' at ({},{},{}) — needs at least 1 air gap (pitch >= 2)",
                        q.x, q.y, q.z
                    ));
                }
            }
        }
        Ok(())
    }

    /// Whether the vertical column `x, z, y0..=y1` is entirely free.
    pub fn col_free(&self, x: i32, z: i32, y0: i32, y1: i32) -> bool {
        (y0..=y1).all(|y| !self.ws.cells().contains_key(&Pos::new(x, y, z)))
    }

    fn ok_of(&self, ctx: &RouteCtx) -> BTreeSet<String> {
        self.nets[ctx.net].ok_labels()
    }

    fn wire_climb_ok(&self, sup: Pos) -> bool {
        match self.ws.get(sup) {
            None => true, // emitter places solid stone
            Some(b) => descriptor(b).is_some_and(|s| s.wire_climb()),
        }
    }
}

impl<'a> Fabric for RedstoneFabric<'a> {
    type Memory = StairMem;
    type Tag = RMove;

    fn start_memory(&self) -> StairMem {
        StairMem::default()
    }

    fn moves(&self, from: &State<StairMem>, _ctx: &RouteCtx) -> Vec<Candidate<StairMem, RMove>> {
        let p = from.pos;
        let mut out = Vec::new();
        for (dx, dz) in H_MOVES {
            let to = p.offset(dx, 0, dz);
            out.push(Candidate {
                to: State {
                    pos: to,
                    mem: StairMem::default(),
                },
                base_cost: 1,
                tag: RMove::H,
                footprint: vec![to, to.offset(0, -1, 0)],
            });
            if from.mem.chain < self.budget.stair_cap {
                for (dy, tag) in [(1, RMove::Up), (-1, RMove::Down)] {
                    let to = p.offset(dx, dy, dz);
                    out.push(Candidate {
                        to: State {
                            pos: to,
                            mem: StairMem {
                                chain: from.mem.chain + 1,
                                prev: Some((dx, dz)),
                            },
                        },
                        base_cost: 3,
                        tag,
                        footprint: vec![to, to.offset(0, -1, 0)],
                    });
                }
            }
        }
        // Via climbs, one per template per direction.
        for (vid, via) in self.vias.templates().iter().enumerate() {
            match via.kind {
                ViaKind::TorchLadder => {
                    for (dx, dz) in H_MOVES {
                        let exit = p.offset(via.reach * dx, via.rise(), via.reach * dz);
                        let entry = p.offset(dx, 0, dz);
                        let mut footprint = vec![entry, entry.offset(0, -1, 0)];
                        for k in 0..=via.rise() {
                            footprint.push(Pos::new(exit.x, p.y + k, exit.z));
                        }
                        out.push(Candidate {
                            to: State {
                                pos: exit,
                                mem: StairMem::default(),
                            },
                            base_cost: via.cost,
                            tag: RMove::Climb { dx, dz, via: vid },
                            footprint,
                        });
                    }
                }
                ViaKind::GlassTower { rise } => {
                    if from.mem.chain > 0 {
                        continue;
                    }
                    for (dx, dz) in H_MOVES {
                        let exit = p.offset(via.reach * dx, rise, via.reach * dz);
                        let mut footprint = Vec::with_capacity((rise as usize) * 2);
                        for k in 1..=rise {
                            let (gx, gz) = if k % 2 == 1 {
                                (p.x + dx, p.z + dz)
                            } else {
                                (p.x, p.z)
                            };
                            footprint.push(Pos::new(gx, p.y + k - 1, gz));
                            footprint.push(Pos::new(gx, p.y + k, gz));
                        }
                        out.push(Candidate {
                            to: State {
                                pos: exit,
                                mem: StairMem {
                                    chain: self.budget.stair_cap,
                                    prev: None,
                                },
                            },
                            base_cost: via.cost,
                            tag: RMove::Climb { dx, dz, via: vid },
                            footprint,
                        });
                    }
                }
            }
        }
        out
    }

    fn legal(
        &self,
        from: &State<StairMem>,
        cand: &Candidate<StairMem, RMove>,
        ctx: &RouteCtx,
    ) -> bool {
        let q = cand.to.pos;
        let p = from.pos;
        if !self.in_bounds(q) {
            return false;
        }
        let ok = self.ok_of(ctx);
        if !self.dust_ok(q, &ok) {
            return false;
        }
        match &cand.tag {
            RMove::H => true,
            RMove::Up => {
                // RULE: stair corner cells must be clear — a solid conductor
                // above the lower dust cuts the diagonal (silent opens).
                if self.ws.solid_at(p.offset(0, 1, 0)) {
                    return false;
                }
                if !self.wire_climb_ok(q.offset(0, -1, 0)) {
                    return false;
                }
                !is_switchback(from, q, p)
            }
            RMove::Down => {
                // Same corner rule, descending.
                if self.ws.solid_at(Pos::new(q.x, p.y, q.z)) {
                    return false;
                }
                // VANILLA DIODE LAW: dust sitting on a transparent support
                // (glass, glowstone, top slab) cannot conduct downhill.
                let p_sup = p.offset(0, -1, 0);
                if self.ws.get(p_sup).is_some() && !self.ws.solid_at(p_sup) {
                    return false;
                }
                !is_switchback(from, q, p)
            }
            RMove::Climb { dx, dz, via } => {
                let t = self.vias.get(*via);
                match t.kind {
                    ViaKind::TorchLadder => {
                        let entry = p.offset(*dx, 0, *dz);
                        if !self.in_bounds(entry) {
                            return false;
                        }
                        self.dust_ok(entry, &ok)
                            && self.col_free(q.x, q.z, p.y, p.y + t.column_top())
                    }
                    ViaKind::GlassTower { rise } => {
                        if from.mem.chain > 0 {
                            return false;
                        }
                        if !self.col_free(p.x + dx, p.z + dz, p.y, p.y + rise)
                            || !self.col_free(p.x, p.z, p.y + 1, p.y + rise)
                        {
                            return false;
                        }
                        for k in 1..=rise {
                            let (gx, gz) = if k % 2 == 1 {
                                (p.x + dx, p.z + dz)
                            } else {
                                (p.x, p.z)
                            };
                            let dp = Pos::new(gx, p.y + k, gz);
                            if !self.in_bounds(dp) {
                                return false;
                            }
                            for nb in nets::neighbours(self.ws.cells(), dp) {
                                if let Some(lab) = self.ws.label(nb) {
                                    if !ok.contains(lab) {
                                        return false;
                                    }
                                }
                            }
                        }
                        true
                    }
                }
            }
        }
    }

    fn budget(&self) -> Budget {
        self.budget.core()
    }
}

fn is_switchback(from: &State<StairMem>, q: Pos, p: Pos) -> bool {
    if let Some(prev) = from.mem.prev {
        (q.x - p.x, q.z - p.z) == (-prev.0, -prev.1)
    } else {
        false
    }
}

// ============================================================================
// High-Speed Precompiled Spatial Cache for A* & Negotiated Congestion
// ============================================================================

const FLAG_OCCUPIED: u8 = 1 << 0;
const FLAG_DUST: u8 = 1 << 1;
const FLAG_SOLID: u8 = 1 << 2;
const FLAG_STURDY: u8 = 1 << 3;
const FLAG_WIRE_CLIMB: u8 = 1 << 4;
const FLAG_DIAG_DUST: u8 = 1 << 5;
const FLAG_PIN: u8 = 1 << 6;
const FLAG_STATIC_OK: u8 = 1 << 7;

#[derive(Clone, Copy, Default)]
struct CellEntry {
    flags: u8,
    label_id: u32, // 0 = unlabeled, >= 1 = interned net label id
}

#[derive(Default)]
struct FxHasher {
    hash: u64,
}

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.hash
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        let mut h = self.hash;
        let (chunks, rem) = bytes.as_chunks::<8>();
        for chunk in chunks {
            let v = u64::from_ne_bytes(*chunk);
            h = (h.rotate_left(5) ^ v).wrapping_mul(K);
        }
        if !rem.is_empty() {
            let mut v = 0u64;
            for &b in rem {
                v = (v << 8) | b as u64;
            }
            h = (h.rotate_left(5) ^ v).wrapping_mul(K);
        }
        self.hash = h;
    }
    #[inline]
    fn write_i32(&mut self, i: i32) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        self.hash = (self.hash.rotate_left(5) ^ (i as u32 as u64)).wrapping_mul(K);
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;

enum CellStore {
    Dense {
        ox: i32,
        oy: i32,
        oz: i32,
        sx: usize,
        sy: usize,
        sz: usize,
        data: Vec<CellEntry>,
    },
    Sparse(FastMap<Pos, CellEntry>),
}

impl CellStore {
    #[inline]
    fn get(&self, p: Pos) -> CellEntry {
        match self {
            CellStore::Dense {
                ox,
                oy,
                oz,
                sx,
                sy,
                sz,
                data,
            } => {
                let dx = p.x.wrapping_sub(*ox) as usize;
                let dy = p.y.wrapping_sub(*oy) as usize;
                let dz = p.z.wrapping_sub(*oz) as usize;
                if dx < *sx && dy < *sy && dz < *sz {
                    data[(dy * *sz + dz) * *sx + dx]
                } else {
                    CellEntry::default()
                }
            }
            CellStore::Sparse(map) => map.get(&p).copied().unwrap_or_default(),
        }
    }

    #[inline]
    fn set(&mut self, p: Pos, entry: CellEntry) {
        match self {
            CellStore::Dense {
                ox,
                oy,
                oz,
                sx,
                sy,
                sz,
                data,
            } => {
                let dx = p.x.wrapping_sub(*ox) as usize;
                let dy = p.y.wrapping_sub(*oy) as usize;
                let dz = p.z.wrapping_sub(*oz) as usize;
                if dx < *sx && dy < *sy && dz < *sz {
                    data[(dy * *sz + dz) * *sx + dx] = entry;
                }
            }
            CellStore::Sparse(map) => {
                map.insert(p, entry);
            }
        }
    }
}

/// Precompiled read-only snapshot of [`RedstoneFabric`] used internally by
/// [`crate::router::RedstoneRouter`] to eliminate per-node `BTreeMap` lookups,
/// block-state string parsing, and heap allocations during A* search.
pub(crate) struct CompiledFabric<'a> {
    store: CellStore,
    /// Per-net allowed label IDs (usually 1-2 integers).
    ok_ids: Vec<Vec<u32>>,
    bounds: Option<Aabb>,
    region: Option<&'a RoutingRegion>,
    budget: SignalBudget,
    vias: &'a ViaRegistry,
}

impl<'a> CompiledFabric<'a> {
    pub(crate) fn compile(f: &RedstoneFabric<'a>) -> Self {
        Self::compile_with_pins(f, &[])
    }

    /// Compile `f` and stamp every `(net_idx, pin_pos)` virtual endpoint keepout
    /// so no foreign net can step on, adjacent to, or place a support/via on
    /// another net's source or destination pin.
    pub(crate) fn compile_with_pins(f: &RedstoneFabric<'a>, pin_keepouts: &[(usize, Pos)]) -> Self {
        let mut interner: HashMap<&'a str, u32> = HashMap::new();
        let mut next_id = 1u32;
        let mut intern = |s: &'a str| -> u32 {
            if let Some(&id) = interner.get(s) {
                id
            } else {
                let id = next_id;
                next_id += 1;
                interner.insert(s, id);
                id
            }
        };

        // Intern all labels present in workspace and net specs.
        for lab in f.ws.labels().values() {
            intern(lab.as_str());
        }
        let ok_ids: Vec<Vec<u32>> = f
            .nets
            .iter()
            .map(|n| {
                let mut ids = Vec::with_capacity(1 + n.friendly.len());
                ids.push(intern(n.label.as_str()));
                for fr in &n.friendly {
                    let id = intern(fr.as_str());
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                ids
            })
            .collect();

        // Decide dense vs sparse store: allocate a dense 3D array when the
        // padded bounding box fits cleanly in L2 cache.
        let cells = f.ws.cells();
        let max_dense: usize = 131_072;
        let dense_dims = f.bounds.and_then(|bb| {
            let pad_xz = 2i32;
            let pad_y_lo = 3i32;
            let pad_y_hi = 3i32;
            let ox = bb.min.x.checked_sub(pad_xz)?;
            let oy = bb.min.y.checked_sub(pad_y_lo)?;
            let oz = bb.min.z.checked_sub(pad_xz)?;
            let sx = usize::try_from(
                i64::from(bb.max.x) - i64::from(bb.min.x) + 1 + 2 * i64::from(pad_xz),
            )
            .ok()?;
            let sy = usize::try_from(
                i64::from(bb.max.y) - i64::from(bb.min.y) + 1 + i64::from(pad_y_lo) + i64::from(pad_y_hi),
            )
            .ok()?;
            let sz = usize::try_from(
                i64::from(bb.max.z) - i64::from(bb.min.z) + 1 + 2 * i64::from(pad_xz),
            )
            .ok()?;
            let vol = sx.checked_mul(sy)?.checked_mul(sz)?;
            (vol <= max_dense && (vol <= 32_768 || cells.len() * 16 >= vol))
                .then_some((ox, oy, oz, sx, sy, sz, vol))
        });

        let mut store = if let Some((ox, oy, oz, sx, sy, sz, vol)) = dense_dims {
            let mut data = vec![CellEntry::default(); vol];
            for (&p, blk) in cells {
                let dx = p.x.wrapping_sub(ox) as usize;
                let dy = p.y.wrapping_sub(oy) as usize;
                let dz = p.z.wrapping_sub(oz) as usize;
                if dx < sx && dy < sy && dz < sz {
                    data[(dy * sz + dz) * sx + dx] =
                        Self::make_entry(p, blk, f.ws, &interner);
                }
            }
            CellStore::Dense {
                ox,
                oy,
                oz,
                sx,
                sy,
                sz,
                data,
            }
        } else {
            let mut map: FastMap<Pos, CellEntry> =
                FastMap::with_capacity_and_hasher(cells.len() + pin_keepouts.len(), Default::default());
            for (&p, blk) in cells {
                map.insert(p, Self::make_entry(p, blk, f.ws, &interner));
            }
            CellStore::Sparse(map)
        };

        // Precompute FLAG_DIAG_DUST for every existing dust cell once.
        let dust_positions: Vec<Pos> = cells
            .iter()
            .filter(|(_, b)| blocks::is_dust(b))
            .map(|(p, _)| *p)
            .collect();
        for p in dust_positions {
            let mut has_diag = false;
            let above_solid = (store.get(p.offset(0, 1, 0)).flags & FLAG_SOLID) != 0;
            for (dx, dz) in H_MOVES {
                let side_solid = (store.get(p.offset(dx, 0, dz)).flags & FLAG_SOLID) != 0;
                if !side_solid && (store.get(p.offset(dx, -1, dz)).flags & FLAG_DUST) != 0 {
                    has_diag = true;
                    break;
                }
                if !above_solid && (store.get(p.offset(dx, 1, dz)).flags & FLAG_DUST) != 0 {
                    has_diag = true;
                    break;
                }
            }
            if has_diag {
                let mut e = store.get(p);
                e.flags |= FLAG_DIAG_DUST;
                store.set(p, e);
            }
        }

        // Stamp virtual pin keepouts so foreign nets cannot walk on, adjacent to,
        // or place supports/vias across another net's source/destination pin.
        for &(net_idx, pin_pos) in pin_keepouts {
            let Some(&label_id) = ok_ids.get(net_idx).and_then(|v| v.first()) else {
                continue;
            };
            let cur = store.get(pin_pos);
            if (cur.flags & FLAG_OCCUPIED) == 0 && (cur.flags & FLAG_PIN) == 0 {
                store.set(
                    pin_pos,
                    CellEntry {
                        flags: FLAG_PIN | FLAG_DUST,
                        label_id,
                    },
                );
            }
        }

        // Precompute FLAG_STATIC_OK for empty cells inside bounds on dense stores
        // so the hot A* `dust_ok` check resolves in a single bitmask test.
        if let (Some(bb), CellStore::Dense { .. }) = (f.bounds, &store) {
            let mut static_ok_cells = Vec::new();
            for y in bb.min.y..=bb.max.y {
                for z in bb.min.z..=bb.max.z {
                    for x in bb.min.x..=bb.max.x {
                        let p = Pos::new(x, y, z);
                        let cell = store.get(p);
                        if (cell.flags & (FLAG_OCCUPIED | FLAG_PIN)) != 0 {
                            continue;
                        }
                        let sup = store.get(Pos::new(x, y - 1, z));
                        if (sup.flags & (FLAG_OCCUPIED | FLAG_PIN)) != 0 {
                            if (sup.flags & FLAG_STURDY) == 0 {
                                continue;
                            }
                        } else if (store.get(Pos::new(x, y - 2, z)).flags & FLAG_DIAG_DUST) != 0 {
                            continue;
                        }
                        let above_solid =
                            (store.get(Pos::new(x, y + 1, z)).flags & FLAG_SOLID) != 0;
                        let mut any_labeled_dust = false;
                        for (dx, dz) in H_MOVES {
                            let side = store.get(Pos::new(x + dx, y, z + dz));
                            if (side.flags & FLAG_DUST) != 0 && side.label_id != 0 {
                                any_labeled_dust = true;
                                break;
                            }
                            if (side.flags & FLAG_SOLID) == 0 {
                                let low = store.get(Pos::new(x + dx, y - 1, z + dz));
                                if (low.flags & FLAG_DUST) != 0 && low.label_id != 0 {
                                    any_labeled_dust = true;
                                    break;
                                }
                            }
                            if !above_solid {
                                let high = store.get(Pos::new(x + dx, y + 1, z + dz));
                                if (high.flags & FLAG_DUST) != 0 && high.label_id != 0 {
                                    any_labeled_dust = true;
                                    break;
                                }
                            }
                        }
                        if !any_labeled_dust {
                            static_ok_cells.push(p);
                        }
                    }
                }
            }
            for p in static_ok_cells {
                let mut e = store.get(p);
                e.flags |= FLAG_STATIC_OK;
                store.set(p, e);
            }
        }

        CompiledFabric {
            store,
            ok_ids,
            bounds: f.bounds,
            region: f.region,
            budget: f.budget,
            vias: f.vias,
        }
    }

    fn make_entry(
        p: Pos,
        blk: &str,
        ws: &Workspace,
        interner: &HashMap<&str, u32>,
    ) -> CellEntry {
        let mut flags = FLAG_OCCUPIED;
        if blocks::is_dust(blk) {
            flags |= FLAG_DUST;
        }
        if let Some(d) = descriptor(blk) {
            if d.redstone_conductor() {
                flags |= FLAG_SOLID;
            }
            if d.wire_support() {
                flags |= FLAG_STURDY;
            }
            if d.wire_climb() {
                flags |= FLAG_WIRE_CLIMB;
            }
        }
        let label_id = ws
            .label(p)
            .and_then(|l| interner.get(l).copied())
            .unwrap_or(0);
        CellEntry { flags, label_id }
    }

    #[inline]
    fn in_bounds(&self, p: Pos) -> bool {
        self.bounds.is_none_or(|b| b.contains(p)) && self.region.is_none_or(|r| r.contains(p))
    }

    #[inline]
    fn label_ok(&self, net: usize, label_id: u32) -> bool {
        label_id != 0 && self.ok_ids[net].contains(&label_id)
    }

    #[inline]
    fn solid_at(&self, p: Pos) -> bool {
        (self.store.get(p).flags & FLAG_SOLID) != 0
    }

    #[inline]
    fn col_free(&self, x: i32, z: i32, y0: i32, y1: i32, net: usize) -> bool {
        for y in y0..=y1 {
            let e = self.store.get(Pos::new(x, y, z));
            if (e.flags & FLAG_OCCUPIED) != 0
                || ((e.flags & FLAG_PIN) != 0 && !self.label_ok(net, e.label_id))
            {
                return false;
            }
        }
        true
    }

    #[inline]
    fn foreign_dust_adjacent(&self, p: Pos, net: usize) -> bool {
        let above_solid = self.solid_at(p.offset(0, 1, 0));
        for (dx, dz) in H_MOVES {
            let side = self.store.get(p.offset(dx, 0, dz));
            if (side.flags & FLAG_DUST) != 0
                && side.label_id != 0
                && !self.label_ok(net, side.label_id)
            {
                return true;
            }
            if (side.flags & FLAG_SOLID) == 0 {
                let low = self.store.get(p.offset(dx, -1, dz));
                if (low.flags & FLAG_DUST) != 0
                    && low.label_id != 0
                    && !self.label_ok(net, low.label_id)
                {
                    return true;
                }
            }
            if !above_solid {
                let high = self.store.get(p.offset(dx, 1, dz));
                if (high.flags & FLAG_DUST) != 0
                    && high.label_id != 0
                    && !self.label_ok(net, high.label_id)
                {
                    return true;
                }
            }
        }
        false
    }

    #[inline]
    fn dust_ok(&self, p: Pos, net: usize) -> bool {
        let cell = self.store.get(p);
        if (cell.flags & FLAG_STATIC_OK) != 0 {
            return true;
        }
        if (cell.flags & (FLAG_OCCUPIED | FLAG_PIN)) != 0 {
            return self.label_ok(net, cell.label_id);
        }
        let sup = self.store.get(p.offset(0, -1, 0));
        if (sup.flags & (FLAG_OCCUPIED | FLAG_PIN)) != 0 {
            if (sup.flags & FLAG_STURDY) == 0 {
                return false;
            }
        } else {
            let below = self.store.get(p.offset(0, -2, 0));
            if (below.flags & FLAG_DIAG_DUST) != 0 {
                return false;
            }
        }
        !self.foreign_dust_adjacent(p, net)
    }

    #[inline]
    fn wire_climb_ok(&self, sup: Pos) -> bool {
        let e = self.store.get(sup);
        (e.flags & FLAG_OCCUPIED) == 0 || (e.flags & FLAG_WIRE_CLIMB) != 0
    }

    /// Ultra-fast bounded plain-3D reachability pre-check (ignoring `StairMem`)
    /// to catch walled-off / enclosed `src` or `dst` pockets in `<0.1ms`
    /// instead of burning `max_iter` A* expansions.
    pub(crate) fn fast_reachability_check(
        &self,
        src: Pos,
        dsts: &BTreeSet<Pos>,
        net: usize,
        limit: usize,
    ) -> Result<(), String> {
        if dsts.contains(&src) {
            return Ok(());
        }
        // Forward pocket check from src.
        if let Some(reached) = self.bounded_pocket_size(src, dsts, net, limit, true) {
            return Err(format!(
                "source ({},{},{}) is boxed in / walled off (only {reached} reachable cells)",
                src.x, src.y, src.z
            ));
        }
        // Reverse pocket check from single dst (most common case).
        if dsts.len() == 1 {
            let dst = *dsts.iter().next().unwrap();
            let src_set: BTreeSet<Pos> = std::iter::once(src).collect();
            if let Some(reached) = self.bounded_pocket_size(dst, &src_set, net, limit, false) {
                return Err(format!(
                    "destination ({},{},{}) is boxed in / walled off (only {reached} reachable cells)",
                    dst.x, dst.y, dst.z
                ));
            }
        }
        Ok(())
    }

    /// Returns `Some(pocket_size)` if `start` is provably trapped in a finite
    /// pocket smaller than `limit` that does not contain any target; `None` if
    /// it reaches a target or expands beyond `limit`.
    fn bounded_pocket_size(
        &self,
        start: Pos,
        targets: &BTreeSet<Pos>,
        net: usize,
        limit: usize,
        forward: bool,
    ) -> Option<usize> {
        let mut visited: FastMap<Pos, ()> = FastMap::default();
        let mut q = VecDeque::new();
        visited.insert(start, ());
        q.push_back(start);

        while let Some(p) = q.pop_front() {
            if visited.len() >= limit {
                return None;
            }
            for (dx, dz) in H_MOVES {
                for dy in [-1, 0, 1] {
                    let np = p.offset(dx, dy, dz);
                    if !self.in_bounds(np) || visited.contains_key(&np) {
                        continue;
                    }
                    if !self.dust_ok(np, net) {
                        continue;
                    }
                    // Check step cut cells (conservative: if either direction could pass).
                    if dy == 1 {
                        if forward && self.solid_at(p.offset(0, 1, 0)) {
                            continue;
                        }
                        if !forward && self.solid_at(Pos::new(np.x, p.y, np.z)) {
                            continue;
                        }
                    } else if dy == -1 {
                        if forward && self.solid_at(Pos::new(np.x, p.y, np.z)) {
                            continue;
                        }
                        if !forward && self.solid_at(p.offset(0, 1, 0)) {
                            continue;
                        }
                    }
                    if targets.contains(&np) {
                        return None;
                    }
                    visited.insert(np, ());
                    q.push_back(np);
                }
            }
            // Also account for vertical vias so 1x1 chimneys are never false-flagged.
            for via in self.vias.templates() {
                let rise = via.rise();
                for (dx, dz) in H_MOVES {
                    let np = if forward {
                        p.offset(via.reach * dx, rise, via.reach * dz)
                    } else {
                        p.offset(-via.reach * dx, -rise, -via.reach * dz)
                    };
                    if !self.in_bounds(np) || visited.contains_key(&np) {
                        continue;
                    }
                    if !self.dust_ok(np, net) {
                        continue;
                    }
                    let ok_via = match via.kind {
                        ViaKind::TorchLadder => {
                            let (base, top_col) = if forward { (p, np) } else { (np, p) };
                            let entry = base.offset(dx, 0, dz);
                            self.in_bounds(entry)
                                && self.dust_ok(entry, net)
                                && self.col_free(
                                    top_col.x,
                                    top_col.z,
                                    base.y,
                                    base.y + via.column_top(),
                                    net,
                                )
                        }
                        ViaKind::GlassTower { rise: r } => {
                            let base = if forward { p } else { np };
                            self.col_free(base.x + dx, base.z + dz, base.y, base.y + r, net)
                                && self.col_free(base.x, base.z, base.y + 1, base.y + r, net)
                        }
                    };
                    if ok_via {
                        if targets.contains(&np) {
                            return None;
                        }
                        visited.insert(np, ());
                        q.push_back(np);
                    }
                }
            }
        }
        Some(visited.len())
    }
}

impl<'a> Fabric for CompiledFabric<'a> {
    type Memory = StairMem;
    type Tag = RMove;

    fn start_memory(&self) -> StairMem {
        StairMem::default()
    }

    fn moves(&self, from: &State<StairMem>, _ctx: &RouteCtx) -> Vec<Candidate<StairMem, RMove>> {
        // Fallback path (rarely called since `visit_legal_moves` is implemented).
        let p = from.pos;
        let mut out = Vec::new();
        for (dx, dz) in H_MOVES {
            let to = p.offset(dx, 0, dz);
            out.push(Candidate {
                to: State {
                    pos: to,
                    mem: StairMem::default(),
                },
                base_cost: 1,
                tag: RMove::H,
                footprint: vec![to, to.offset(0, -1, 0)],
            });
            if from.mem.chain < self.budget.stair_cap {
                for (dy, tag) in [(1, RMove::Up), (-1, RMove::Down)] {
                    let to = p.offset(dx, dy, dz);
                    out.push(Candidate {
                        to: State {
                            pos: to,
                            mem: StairMem {
                                chain: from.mem.chain + 1,
                                prev: Some((dx, dz)),
                            },
                        },
                        base_cost: 3,
                        tag,
                        footprint: vec![to, to.offset(0, -1, 0)],
                    });
                }
            }
        }
        out
    }

    fn legal(
        &self,
        from: &State<StairMem>,
        cand: &Candidate<StairMem, RMove>,
        ctx: &RouteCtx,
    ) -> bool {
        let q = cand.to.pos;
        let p = from.pos;
        if !self.in_bounds(q) || !self.dust_ok(q, ctx.net) {
            return false;
        }
        match &cand.tag {
            RMove::H => true,
            RMove::Up => {
                !self.solid_at(p.offset(0, 1, 0))
                    && self.wire_climb_ok(q.offset(0, -1, 0))
                    && !is_switchback(from, q, p)
            }
            RMove::Down => {
                if self.solid_at(Pos::new(q.x, p.y, q.z)) {
                    return false;
                }
                let p_sup = self.store.get(p.offset(0, -1, 0));
                if (p_sup.flags & FLAG_OCCUPIED) != 0 && (p_sup.flags & FLAG_SOLID) == 0 {
                    return false;
                }
                !is_switchback(from, q, p)
            }
            RMove::Climb { .. } => false,
        }
    }

    fn visit_legal_moves(
        &self,
        from: &State<StairMem>,
        ctx: &RouteCtx,
        extra_cost: &dyn Fn(Pos) -> u32,
        dust_extra_cost: &dyn Fn(Pos) -> u32,
        emit: &mut dyn FnMut(State<StairMem>, RMove, u64),
    ) {
        let p = from.pos;
        let net = ctx.net;
        let y_can_up = self.bounds.is_none_or(|b| p.y < b.max.y);
        let y_can_down = self.bounds.is_none_or(|b| p.y > b.min.y);
        let can_stair = from.mem.chain < self.budget.stair_cap && (y_can_up || y_can_down);
        let up_cut_blocked = !y_can_up || (can_stair && self.solid_at(p.offset(0, 1, 0)));
        let p_sup = if can_stair && y_can_down {
            self.store.get(p.offset(0, -1, 0))
        } else {
            CellEntry::default()
        };
        let down_diode_blocked =
            !y_can_down || ((p_sup.flags & FLAG_OCCUPIED) != 0 && (p_sup.flags & FLAG_SOLID) == 0);

        for (dx, dz) in H_MOVES {
            // Horizontal move
            let to_h = p.offset(dx, 0, dz);
            if self.in_bounds(to_h) && self.dust_ok(to_h, net) {
                let cost = 1u64
                    + extra_cost(to_h) as u64
                    + extra_cost(to_h.offset(0, -1, 0)) as u64
                    + dust_extra_cost(to_h) as u64;
                emit(
                    State {
                        pos: to_h,
                        mem: StairMem::default(),
                    },
                    RMove::H,
                    cost,
                );
            }

            if can_stair {
                let switchback = from
                    .mem
                    .prev
                    .is_some_and(|prev| (dx, dz) == (-prev.0, -prev.1));
                if !switchback {
                    let next_mem = StairMem {
                        chain: from.mem.chain + 1,
                        prev: Some((dx, dz)),
                    };
                    // Stair Up
                    if !up_cut_blocked {
                        let to_u = p.offset(dx, 1, dz);
                        if self.in_bounds(to_u)
                            && self.wire_climb_ok(to_u.offset(0, -1, 0))
                            && self.dust_ok(to_u, net)
                        {
                            let cost = 3u64
                                + extra_cost(to_u) as u64
                                + extra_cost(to_u.offset(0, -1, 0)) as u64
                                + dust_extra_cost(to_u) as u64;
                            emit(
                                State {
                                    pos: to_u,
                                    mem: next_mem,
                                },
                                RMove::Up,
                                cost,
                            );
                        }
                    }
                    // Stair Down
                    if !down_diode_blocked && !self.solid_at(p.offset(dx, 0, dz)) {
                        let to_d = p.offset(dx, -1, dz);
                        if self.in_bounds(to_d) && self.dust_ok(to_d, net) {
                            let cost = 3u64
                                + extra_cost(to_d) as u64
                                + extra_cost(to_d.offset(0, -1, 0)) as u64
                                + dust_extra_cost(to_d) as u64;
                            emit(
                                State {
                                    pos: to_d,
                                    mem: next_mem,
                                },
                                RMove::Down,
                                cost,
                            );
                        }
                    }
                }
            }
        }

        // Via climbs (skip entirely if max_y bound cannot fit any via rise)
        if !y_can_up {
            return;
        }
        for (vid, via) in self.vias.templates().iter().enumerate() {
            if let Some(b) = self.bounds {
                if p.y + via.rise() > b.max.y {
                    continue;
                }
            }
            match via.kind {
                ViaKind::TorchLadder => {
                    let rise = via.rise();
                    let col_top = via.column_top();
                    for (dx, dz) in H_MOVES {
                        let exit = p.offset(via.reach * dx, rise, via.reach * dz);
                        if !self.in_bounds(exit) {
                            continue;
                        }
                        let entry = p.offset(dx, 0, dz);
                        if !self.in_bounds(entry)
                            || !self.dust_ok(exit, net)
                            || !self.dust_ok(entry, net)
                            || !self.col_free(exit.x, exit.z, p.y, p.y + col_top, net)
                        {
                            continue;
                        }
                        let mut cost = via.cost as u64
                            + extra_cost(entry) as u64
                            + extra_cost(entry.offset(0, -1, 0)) as u64
                            + dust_extra_cost(entry) as u64
                            + dust_extra_cost(exit) as u64;
                        for k in 0..=rise {
                            cost += extra_cost(Pos::new(exit.x, p.y + k, exit.z)) as u64;
                        }
                        emit(
                            State {
                                pos: exit,
                                mem: StairMem::default(),
                            },
                            RMove::Climb { dx, dz, via: vid },
                            cost,
                        );
                    }
                }
                ViaKind::GlassTower { rise } => {
                    if from.mem.chain > 0 {
                        continue;
                    }
                    for (dx, dz) in H_MOVES {
                        let exit = p.offset(via.reach * dx, rise, via.reach * dz);
                        if !self.in_bounds(exit) {
                            continue;
                        }
                        if !self.col_free(p.x + dx, p.z + dz, p.y, p.y + rise, net)
                            || !self.col_free(p.x, p.z, p.y + 1, p.y + rise, net)
                        {
                            continue;
                        }
                        let mut legal = true;
                        let mut cost = via.cost as u64;
                        for k in 1..=rise {
                            let (gx, gz) = if k % 2 == 1 {
                                (p.x + dx, p.z + dz)
                            } else {
                                (p.x, p.z)
                            };
                            let dp = Pos::new(gx, p.y + k, gz);
                            if !self.in_bounds(dp) || self.foreign_dust_adjacent(dp, net) {
                                legal = false;
                                break;
                            }
                            cost += extra_cost(Pos::new(gx, p.y + k - 1, gz)) as u64
                                + extra_cost(dp) as u64
                                + dust_extra_cost(dp) as u64;
                        }
                        if !legal {
                            continue;
                        }
                        emit(
                            State {
                                pos: exit,
                                mem: StairMem {
                                    chain: self.budget.stair_cap,
                                    prev: None,
                                },
                            },
                            RMove::Climb { dx, dz, via: vid },
                            cost,
                        );
                    }
                }
            }
        }
    }

    fn budget(&self) -> Budget {
        self.budget.core()
    }
}
