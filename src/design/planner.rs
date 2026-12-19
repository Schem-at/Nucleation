use super::types::{
    add, axis_run, clearance_scan, is_live_mech, BusLayer, BusState, BusStyle, OccupancyIndex,
    Occupant, P3, PlannedDustView, RunInfo, Segment, SegmentKind,
};
use super::Design;
use crate::design_decay::{Carrier, DecayLedger, CROSSING_ALLOWANCE, DUST_BUDGET};
use crate::routing::engine::blocks as rblocks;
use std::collections::{BTreeMap, BTreeSet};

/// Dust cells a mid-bus segment must assume were already spent when the count
/// entering it is genuinely unknown (a port patch splicing into the middle of
/// somebody else's route). This is the ONLY place a blanket constant is still
/// right: there is no upstream geometry to measure.
///
/// Refresh spacing everywhere else is decided by
/// [`crate::design_decay::DecayLedger`] from the strength actually spent — see
/// that module for why a single constant was both too dense on a straight run
/// and too optimistic through a form conversion.
pub(super) const UNKNOWN_ARRIVAL: u32 = DUST_BUDGET / 2;

/// Dust cells tolerated between refresh stations INSIDE a level shift. A
/// staircase cell cannot host a repeater (a repeater does not power
/// diagonally), so a slope spends the signal 2 cells per level; leaving 2 in
/// hand keeps the exit cell plus a joint column inside dust's reach.
const SHIFT_DUST_CAP: u32 = DUST_BUDGET - 2;

/// One column of the verified BUS LEVEL-SHIFT tile ([`shift_plan`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ShiftCell {
    /// The dust the stack steps OFF toward the next level.
    Step,
    /// The dust the stack LANDS on, one level away.
    Land,
    /// Flat dust resuming the bus form at the shifted level.
    Flat,
    /// Refresh station entry block (weak-powered by the dust pointing in).
    Entry,
    /// Refresh station repeater, on a conducting floor.
    Rep,
    /// Refresh station exit block (strongly powered: a fresh 15 out).
    Exit,
}

/// The column plan of a `k`-level shift of a dense 2y-pitch stack:
/// `(offset along the axis, level RELATIVE to the entry level, cell)`, plus
/// the dust-since-refresh count on the way out.
///
/// A level costs TWO columns — step off, land — so the slope is 1 y per 2
/// cells. A continuous 1y-per-1x staircase is IMPOSSIBLE for a dense stack:
/// every cell would be both the step-UPPER of the next diagonal (its support
/// must CONDUCT, the diode law) and the cap over bit n-1's in-use lower
/// diagonal (its support must INSULATE, the cut law) — an over-constrained
/// cell, i.e. the geometry itself is wrong. Landing flat for one cell splits
/// those two roles across two columns: THE ALTERNATION.
///
/// Because stairs cannot host repeaters, a station is inserted before any
/// level whose two dust cells would blow [`SHIFT_DUST_CAP`] — which also
/// refreshes a stale arrival on entry. `k` is therefore unbounded.
///
/// Verified in mc-tick by `redstone-eda/bus_levelshift.py`: 8-bit stack,
/// k in {1,2,3,5,8} x {down,up} x {fresh,stale} arrival, walking-ones /
/// all-on / alternating / 8 random patterns, 3040 output checks, zero
/// crosstalk. All-solid, all-glass and swapped-parity variants all FAIL,
/// so the alternation below is load-bearing in both directions.
/// `exit_reserve` is the strength the geometry PAST the tile's exit spends and
/// cannot refresh — a sink's form adapter. A shift placed hard against the sink
/// end exits onto that anchor with nothing between, so without this the tile's
/// stale-exit case (`SHIFT_DUST_CAP` spent, plus the exit cell) and the
/// adapter's own debt add up past dust's reach. One trailing station buys it
/// back; it is the same Entry/Rep/Exit triple the tile already inserts mid-slope
/// and `bus_levelshift.py` already verifies against a stale arrival.
fn shift_plan(
    k: u32,
    down: bool,
    since0: u32,
    exit_reserve: u32,
) -> (Vec<(i32, i32, ShiftCell)>, u32) {
    let sgn = if down { -1 } else { 1 };
    let mut cols = Vec::new();
    let (mut o, mut dy, mut since) = (0i32, 0i32, since0);
    let station = |cols: &mut Vec<(i32, i32, ShiftCell)>, o: &mut i32, dy: i32| {
        for kind in [ShiftCell::Entry, ShiftCell::Rep, ShiftCell::Exit] {
            cols.push((*o, dy, kind));
            *o += 1;
        }
    };
    for _ in 0..k {
        if since + 2 > SHIFT_DUST_CAP {
            station(&mut cols, &mut o, dy);
            since = 0;
        }
        cols.push((o, dy, ShiftCell::Step));
        o += 1;
        dy += sgn;
        cols.push((o, dy, ShiftCell::Land));
        o += 1;
        since += 2;
    }
    // The exit cell is one more dust cell, and whatever waits past it spends
    // `exit_reserve` more with nothing to refresh in between.
    if since + 1 + exit_reserve > DUST_BUDGET {
        station(&mut cols, &mut o, dy);
        since = 0;
    }
    cols.push((o, dy, ShiftCell::Flat));
    (cols, since + 1)
}

/// Cells of straight run a `k`-level shift consumes (entry cell included).
fn shift_len(k: u32, down: bool, since0: u32, exit_reserve: u32) -> i32 {
    shift_plan(k, down, since0, exit_reserve)
        .0
        .last()
        .map_or(0, |c| c.0 + 1)
}

/// The MOST cells a `k`-level shift can ever consume when what follows its exit
/// spends `exit_reserve`.
///
/// The tile's real length depends on how much of the dust budget the leg into
/// it already spent — a stale arrival buys a leading refresh station, three
/// cells the caller cannot know about before planning that leg. Placement is
/// therefore checked against the worst case, so a tile can never grow past the
/// room reserved for it and leave a gap at its exit.
fn shift_len_max(k: u32, down: bool, exit_reserve: u32) -> i32 {
    shift_len(k, down, SHIFT_DUST_CAP, exit_reserve)
}


/// A planned realization: the new bus's fragment (broken down per
/// segment), the gate joint columns, plus amendments (removals +
/// additions) to the buses it crosses.
#[derive(Clone, Default)]
pub(super) struct Realization {
    pub(super) fragment: BTreeMap<P3, String>,
    pub(super) amendments: Vec<(String, Vec<P3>, BTreeMap<P3, String>)>,
    pub(super) segments: Vec<Segment>,
    pub(super) gate_cells: BTreeMap<String, BTreeSet<P3>>,
}

/// The bus planner: plans cells against the design-wide occupancy index
/// (collisions and instance halos fail loudly AT PLAN TIME, keeping
/// realization atomic), tracks which segment owns each cell, and carries
/// the crossing logic — dip-under tiles where we cross a routed bus,
/// through-bus stations where a routed bus already dips under us.
pub(super) struct Planner<'a> {
    design: &'a Design,
    /// The bus being planned (its own surviving runs are not crossings).
    exclude: Option<&'a str>,
    style: &'a BusStyle,
    occ: &'a OccupancyIndex,
    /// Cells this plan's amendments vacate (free for re-use).
    pub(super) vacated: BTreeSet<P3>,
    pub(super) real: Realization,
    cur_seg: Option<Segment>,
    cur_gate: Option<(String, BTreeSet<P3>)>,
    /// Level hops taken on the current pair. The hop rung plans cross-level
    /// legs, which recurse into `plan_pair`; without this a pair that cannot be
    /// routed at ANY level would hop forever.
    hops: u32,
    /// Signal-strength headroom a run ENDING at each anchor must leave behind,
    /// in dust cells: the debt of a form adapter downstream of that anchor,
    /// measured from the adapter's stamped geometry by
    /// [`crate::design_decay::tile_dust_debt`].
    ///
    /// The router plans the trunk to the ADAPTED anchor and then stops, so
    /// without this the strength the sink's own gather column spends is spent
    /// by nobody's budget. It is the second half of what the old blanket
    /// `REFRESH_AT = 7` was silently reserving.
    pub(super) reserves: BTreeMap<P3, u32>,
}

impl<'a> Planner<'a> {
    pub(super) fn new(
        design: &'a Design,
        exclude: Option<&'a str>,
        style: &'a BusStyle,
        occ: &'a OccupancyIndex,
    ) -> Self {
        Planner {
            design,
            exclude,
            style,
            occ,
            vacated: BTreeSet::new(),
            real: Realization::default(),
            cur_seg: None,
            cur_gate: None,
            hops: 0,
            reserves: BTreeMap::new(),
        }
    }

    /// The exit headroom a run ending at `anchor` must leave (0 unless a form
    /// adapter downstream of it is going to spend some).
    fn exit_reserve(&self, anchor: P3) -> u32 {
        self.reserves.get(&anchor).copied().unwrap_or(0)
    }

    /// Would plain dust at `p` join or energise foreign live redstone?
    ///
    /// The completed-route clearance check remains the authority, but a run
    /// has one cheap repair available before it gets that far: keep this cell
    /// as a directional repeater. This is how the old dense refresh pitch
    /// happened to protect X02; the per-segment strength ledger must preserve
    /// the electrical isolation deliberately rather than by accident.
    fn dust_would_interfere(&self, p: P3) -> bool {
        const OURS: &str = "\0planned-dust";
        // The diagonal law reads the candidate dust's SUPPORT cell. Model the
        // pair together; checking dust against today's fragment (before this
        // run is stamped) would see air underneath it and miss the exact
        // downhill connection we are trying to prevent.
        let view = PlannedDustView {
            occ: self.occ,
            frag: &self.real.fragment,
            dust: p,
            support: (p.0, p.1 - 1, p.2),
            support_block: &self.style.bus_block,
        };
        let ours = crate::routing::transport::Placement {
            mech: crate::routing::transport::Mechanism::Dust,
            cell: crate::routing::Pos::new(p.0, p.1, p.2),
            fwd: (1, 0, 0),
            net: OURS,
        };
        for q in clearance_scan(p, 0) {
            if self.real.fragment.contains_key(&q) || self.vacated.contains(&q) {
                continue;
            }
            let Some((block, owner)) = self.occ.cells.get(&q) else {
                continue;
            };
            let foreign_net = match owner {
                Occupant::Loose => "\0loose",
                Occupant::Instance(name) => name.as_str(),
                Occupant::Bus(name) => {
                    if self.exclude == Some(name.as_str()) {
                        continue;
                    }
                    name.as_str()
                }
            };
            let theirs = crate::routing::transport::Placement {
                mech: crate::routing::transport::mech_of(block),
                cell: crate::routing::Pos::new(q.0, q.1, q.2),
                fwd: crate::routing::transport::fwd_of(block),
                net: foreign_net,
            };
            if is_live_mech(theirs.mech)
                && crate::routing::transport::interferes(&theirs, &ours, &view).is_some()
            {
                return true;
            }
        }
        false
    }

    pub(super) fn begin_segment(&mut self, kind: SegmentKind, a: P3, b: P3) {
        self.cur_seg = Some(Segment {
            kind,
            a,
            b,
            runs: Vec::new(),
            cells: BTreeSet::new(),
        });
    }

    pub(super) fn end_segment(&mut self) {
        if let Some(seg) = self.cur_seg.take() {
            self.real.segments.push(seg);
        }
    }

    pub(super) fn finish(self) -> Realization {
        self.real
    }

    #[allow(clippy::type_complexity)]
    fn snapshot(&self) -> (Realization, Option<Segment>, BTreeSet<P3>) {
        (
            self.real.clone(),
            self.cur_seg.clone(),
            self.vacated.clone(),
        )
    }

    fn restore(&mut self, s: (Realization, Option<Segment>, BTreeSet<P3>)) {
        self.real = s.0;
        self.cur_seg = s.1;
        self.vacated = s.2;
    }

    /// Add a planned cell. Identical double-writes are fine (shared
    /// supports); diverging ones are a planner bug; cells hard-occupied by
    /// anything else, or inside an instance's influence halo, fail with
    /// the owner named.
    pub(super) fn put(&mut self, p: P3, block: &str) -> Result<(), String> {
        if let Some(existing) = self.real.fragment.get(&p) {
            if existing != block {
                return Err(format!(
                    "internal plan conflict at {:?}: `{existing}` vs `{block}`",
                    p
                ));
            }
            return Ok(());
        }
        if !self.vacated.contains(&p) {
            if let Some((existing, owner)) = self.occ.cells.get(&p) {
                if existing != block {
                    let owner = match owner {
                        Occupant::Loose => "loose block layer".to_string(),
                        Occupant::Instance(n) => format!("instance `{n}`"),
                        Occupant::Bus(n) => format!("bus `{n}`"),
                    };
                    return Err(format!(
                        "collision at {:?}: `{existing}` ({owner}) already there, wanted \
                         `{block}`",
                        p
                    ));
                }
            } else if let Some(inst) = self.occ.halos.get(&p) {
                return Err(format!(
                    "cell {:?} lies inside the influence halo of instance `{inst}`",
                    p
                ));
            }
        }
        self.real.fragment.insert(p, block.to_string());
        if let Some(seg) = self.cur_seg.as_mut() {
            seg.cells.insert(p);
        } else if let Some((_, cells)) = self.cur_gate.as_mut() {
            cells.insert(p);
        }
        Ok(())
    }

    /// Plan one trunk waypoint pair, climbing a retry ladder instead of
    /// giving up on the first blocked template:
    ///
    /// 1. the straight run (axis-aligned pairs) or the two single-corner Ls
    ///    (x-first then z-first) — the deterministic templates, tried first so
    ///    an unobstructed design realizes byte-for-byte as it always did;
    /// 2. a real rectilinear corridor from [`crate::design_corridor`], which
    ///    routes AROUND whatever blocked the templates (a foreign instance's
    ///    body or halo, a loose wall, another bus), at three escalating
    ///    efforts — tidier corridors first, then wider search bounds.
    ///
    /// Every rung's failure is collected, so the reason a pair is finally
    /// unroutable names each shape that was tried and why it lost.
    ///
    /// `since0` is the dust count since the last refresh entering the pair;
    /// the exit count is returned so refresh spacing stays sound across
    /// joints.
    pub(super) fn plan_pair(
        &mut self,
        a: P3,
        b: P3,
        width: u8,
        keep: &BTreeSet<P3>,
        since0: u32,
    ) -> Result<u32, String> {
        if a == b {
            return Err("zero-length segment".to_string());
        }
        // Anchors on different levels are not a failure: the bus changes
        // level BY CONSTRUCTION with the verified level-shift tile.
        if a.1 != b.1 {
            return self.plan_pair_across_levels(a, b, width, keep, since0);
        }
        let snap = self.snapshot();
        let mut tried: Vec<String> = Vec::new();

        if let Some(run) = axis_run(a, b, width) {
            match self.plan_run(&run, keep, since0, false, false) {
                Ok(out) => return Ok(out),
                Err(e) => {
                    self.restore(snap.clone());
                    tried.push(format!("straight run: {e}"));
                }
            }
        } else {
            for (corner, x_first) in [((b.0, a.1, a.2), true), ((a.0, a.1, b.2), false)] {
                match self.plan_l(a, b, corner, x_first, width, keep, since0) {
                    Ok(out) => return Ok(out),
                    Err(e) => {
                        self.restore(snap.clone());
                        tried.push(format!(
                            "L corner {}: {e}",
                            if x_first { "x-first" } else { "z-first" }
                        ));
                    }
                }
            }
        }

        // The templates are out of ideas; search for an actual corridor.
        //
        // A corridor may loop back near itself. That is electrically harmless
        // here: every cell a bus lays belongs to ONE net and, at a given
        // level, to one BIT, so two nearby legs carry the same signal — a
        // redundant path, not a short. Different bits cannot meet because the
        // 2y pitch keeps their dust two levels apart, and dust never reads the
        // block above it. `Design::check` (DRC + LVS) is the backstop.
        let mut seen: Vec<Vec<P3>> = Vec::new();
        for (rung, effort) in crate::design_corridor::LADDER.iter().enumerate() {
            let Some(chain) = crate::design_corridor::search(self.occ, a, b, width, *effort) else {
                continue;
            };
            // A rung that reproduces a corridor an earlier rung already failed
            // on cannot do better; skip the replan.
            if seen.contains(&chain) {
                continue;
            }
            seen.push(chain.clone());
            match self.plan_chain(&chain, width, keep, since0) {
                Ok(out) => return Ok(out),
                Err(e) => {
                    self.restore(snap.clone());
                    tried.push(format!(
                        "corridor (effort {}, {} legs via {:?}): {e}",
                        rung + 1,
                        chain.len() - 1,
                        &chain[1..chain.len().saturating_sub(1)]
                    ));
                }
            }
        }
        // LAST RUNG: HOP TO A CLEAR LEVEL.
        //
        // The pair's own level is congested, but the diagnostic's cross-level
        // probe often proves a clear corridor exists a few blocks up or down.
        // That used to be the end of the road — the reason literally said "the
        // bus form cannot ramp between levels, so shift an endpoint's instance
        // in y". It CAN ramp now, so use the level shift to go get that lane
        // instead of asking the user to move a component: hop up, cross at the
        // clear level, hop back down onto the sink.
        //
        // Each leg is cross-level, so it recurses through
        // `plan_pair_across_levels`; `hops` bounds that.
        if self.hops == 0 {
            for dy in [2i32, -2, 4, -4, 6, -6, 8, -8] {
                let y2 = a.1 + dy;
                if y2 < 1 {
                    continue; // the stack's supports would go under the world
                }
                let k = dy.unsigned_abs();
                // Each end needs a shift, plus a cell so neither lands on a port.
                let leg = shift_len_max(k, dy < 0, self.exit_reserve(b)) + 1;
                let along_x = (b.0 - a.0).abs() >= (b.2 - a.2).abs();
                let (span, sign) = if along_x {
                    ((b.0 - a.0).abs(), (b.0 - a.0).signum())
                } else {
                    ((b.2 - a.2).abs(), (b.2 - a.2).signum())
                };
                if span < 2 * leg + 1 {
                    continue;
                }
                let (m1, m2) = if along_x {
                    ((a.0 + sign * leg, y2, a.2), (b.0 - sign * leg, y2, b.2))
                } else {
                    ((a.0, y2, a.2 + sign * leg), (b.0, y2, b.2 - sign * leg))
                };
                self.hops += 1;
                let hop = (|| -> Result<u32, String> {
                    let s1 = self.plan_pair(a, m1, width, keep, since0)?;
                    let s2 = self.plan_pair(m1, m2, width, keep, s1.saturating_add(1))?;
                    self.plan_pair(m2, b, width, keep, s2.saturating_add(1))
                })();
                self.hops -= 1;
                match hop {
                    Ok(out) => return Ok(out),
                    Err(e) => {
                        self.restore(snap.clone());
                        tried.push(format!("level hop to y={y2}: {e}"));
                    }
                }
            }
        }

        Err(crate::design_corridor::diagnose(
            self.occ, a, b, width, &tried,
        ))
    }

    /// Plan a waypoint pair whose anchors sit on DIFFERENT levels: two FLAT
    /// legs (planned by the ordinary machinery — templates, corners,
    /// corridors, crossings) joined by the verified level-shift tile.
    ///
    /// The tile needs `shift_len` cells of straight run on one horizontal
    /// axis, so every placement is a `(axis, position)` pair; they are tried
    /// cheapest-clearance first (the end with more room), and each failure is
    /// collected so an unroutable pair names every placement it tried.
    fn plan_pair_across_levels(
        &mut self,
        a: P3,
        b: P3,
        width: u8,
        keep: &BTreeSet<P3>,
        since0: u32,
    ) -> Result<u32, String> {
        let k = (b.1 - a.1).unsigned_abs();
        let down = b.1 < a.1;
        let len = shift_len_max(k, down, self.exit_reserve(b));
        let places = Self::shift_placements(self.occ, a, b, len, width, keep);
        if places.is_empty() {
            return Err(format!(
                "the anchors are {k} level(s) apart, so the bus must change level: the verified \
                 level-shift tile needs {len} cells of straight run (plus 1 to clear the port) on \
                 one horizontal axis, but the pair only spans {} in x and {} in z between {:?} and \
                 {:?}. Lengthen the run, or split it with a gate so one leg has room",
                (b.0 - a.0).abs(),
                (b.2 - a.2).abs(),
                a,
                b
            ));
        }
        let snap = self.snapshot();
        let mut tried: Vec<String> = Vec::new();
        for (entry, exit, along_x, sign, what) in places {
            match self.plan_shift_route(a, b, entry, along_x, sign, k, down, width, keep, since0) {
                Ok(out) => return Ok(out),
                Err(e) => {
                    self.restore(snap.clone());
                    tried.push(format!("level shift {what} ({entry:?} -> {exit:?}): {e}"));
                }
            }
        }
        Err(format!(
            "the anchors are {k} level(s) apart and every placement of the {len}-cell level-shift \
             tile was blocked: {}",
            tried.join("; ")
        ))
    }

    /// One placement attempt: flat leg into the tile, the tile, flat leg out.
    #[allow(clippy::too_many_arguments)]
    fn plan_shift_route(
        &mut self,
        a: P3,
        b: P3,
        entry: P3,
        along_x: bool,
        sign: i32,
        k: u32,
        down: bool,
        width: u8,
        keep: &BTreeSet<P3>,
        since0: u32,
    ) -> Result<u32, String> {
        let mut since = since0;
        if a != entry {
            since = self
                .plan_pair(a, entry, width, keep, since)
                .map_err(|e| format!("leg into the shift: {e}"))?;
        }
        // A tile whose exit IS the far anchor has nothing after it to carry the
        // sink adapter's debt, so the tile itself must leave the headroom.
        let tile_reserve = self.exit_reserve(b);
        let (out, exit) =
            self.plan_level_shift(entry, along_x, sign, k, down, width, since, tile_reserve)?;
        since = out;
        if exit != b {
            // The tile's exit cell is one more dust cell between refreshes.
            since = self
                .plan_pair(exit, b, width, keep, since)
                .map_err(|e| format!("leg out of the shift: {e}"))?;
        }
        Ok(since)
    }

    /// Candidate placements of a `len`-cell level-shift tile between `a` and
    /// `b`, ordered by clearance (emptiest footprint first). On each axis with
    /// room: hard against the driver end, mid-run, and hard against the sink
    /// end — so a congested endpoint falls through to the open one.
    fn shift_placements(
        occ: &OccupancyIndex,
        a: P3,
        b: P3,
        len: i32,
        width: u8,
        keep: &BTreeSet<P3>,
    ) -> Vec<(P3, P3, bool, i32, &'static str)> {
        let mut out: Vec<(usize, P3, P3, bool, i32, &'static str)> = Vec::new();
        // Longer axis first, so the tie-break after scoring is the roomier one.
        let mut axes = [(true, (b.0 - a.0).abs()), (false, (b.2 - a.2).abs())];
        axes.sort_by_key(|(_, span)| std::cmp::Reverse(*span));
        for (along_x, span) in axes {
            // One cell must stay clear at each end so the tile never lands on
            // a port's own anchor cell.
            if span < len + 1 {
                continue;
            }
            let sign = if along_x {
                (b.0 - a.0).signum()
            } else {
                (b.2 - a.2).signum()
            };
            let a_c = if along_x { a.0 } else { a.2 };
            let slack = span - len - 1;
            for (offset, what) in [
                (1, "at the driver end"),
                (1 + slack / 2, "mid-run"),
                (1 + slack, "at the sink end"),
            ] {
                let start = a_c + sign * offset;
                // Driver-end and mid placements ride the driver's cross-axis
                // row; the sink-end one rides the sink's, so the flat leg out
                // is a straight shot.
                let cross = if offset == 1 + slack {
                    if along_x {
                        b.2
                    } else {
                        b.0
                    }
                } else if along_x {
                    a.2
                } else {
                    a.0
                };
                let (entry, exit) = if along_x {
                    ((start, a.1, cross), (start + sign * (len - 1), b.1, cross))
                } else {
                    ((cross, a.1, start), (cross, b.1, start + sign * (len - 1)))
                };
                let Some(score) = Self::shift_clearance(occ, entry, exit, along_x, width, keep)
                else {
                    continue; // a branch junction falls inside the footprint
                };
                if out.iter().any(|c| c.1 == entry && c.3 == along_x) {
                    continue; // slack 0/1 collapses the three positions
                }
                out.push((score, entry, exit, along_x, sign, what));
            }
        }
        out.sort_by_key(|c| c.0);
        out.into_iter()
            .map(|(_, e, x, ax, s, w)| (e, x, ax, s, w))
            .collect()
    }

    /// How congested a candidate tile footprint is (occupied + halo cells), or
    /// `None` when a branch junction we must keep as plain dust falls inside
    /// it — the tile would eat the junction, so the placement is void.
    fn shift_clearance(
        occ: &OccupancyIndex,
        entry: P3,
        exit: P3,
        along_x: bool,
        width: u8,
        keep: &BTreeSet<P3>,
    ) -> Option<usize> {
        let (lo_a, hi_a) = if along_x {
            (entry.0.min(exit.0), entry.0.max(exit.0))
        } else {
            (entry.2.min(exit.2), entry.2.max(exit.2))
        };
        // The stack sweeps from the lower level's support to the top bit.
        let lo_y = entry.1.min(exit.1) - 1;
        let hi_y = entry.1.max(exit.1) + 2 * (width as i32 - 1);
        let mut score = 0usize;
        for c in lo_a..=hi_a {
            for y in lo_y..=hi_y {
                let p = if along_x {
                    (c, y, entry.2)
                } else {
                    (entry.0, y, c)
                };
                if keep.contains(&p) {
                    return None;
                }
                if occ.cells.contains_key(&p) {
                    score += 4; // a hard cell is worse than a soft halo
                } else if occ.halos.contains_key(&p) {
                    score += 1;
                }
            }
        }
        Some(score)
    }

    /// Stamp the verified BUS LEVEL-SHIFT tile: the whole `width`-bit
    /// 2y-pitch stack changes level by `k`, in form, over
    /// [`shift_len`] cells of straight run from `entry` (bit 0) along the
    /// axis. See [`shift_plan`] for the column plan and its verification.
    ///
    /// Every bit moves in LOCKSTEP, so the 2 y pitch — and with it the
    /// interleave that isolates the bits — is invariant through the shift; an
    /// odd `k` changes the stack's absolute y PARITY, which matters only to
    /// crossings, and those are evaluated per run at the level it actually
    /// runs on.
    #[allow(clippy::too_many_arguments)]
    fn plan_level_shift(
        &mut self,
        entry: P3,
        along_x: bool,
        sign: i32,
        k: u32,
        down: bool,
        width: u8,
        since0: u32,
        exit_reserve: u32,
    ) -> Result<(u32, P3), String> {
        let bus_block = self.style.bus_block.clone();
        let transparent = self.style.transparent_block.clone();
        // Repeater INPUT side faces the driver.
        let toward_driver = if along_x {
            rblocks::facing_name(-sign, 0)
        } else {
            rblocks::facing_name(0, -sign)
        }
        .expect("axis-aligned unit step");
        let (cols, since_out) = shift_plan(k, down, since0, exit_reserve);
        let pos_at = |o: i32, y: i32| -> P3 {
            if along_x {
                (entry.0 + o * sign, y, entry.2)
            } else {
                (entry.0, y, entry.2 + o * sign)
            }
        };
        for bit in 0..width {
            let base = entry.1 + 2 * bit as i32;
            for &(o, dy, kind) in &cols {
                let y = base + dy;
                match kind {
                    // The station blocks float, exactly as in the dip tile.
                    ShiftCell::Entry | ShiftCell::Exit => self.put(pos_at(o, y), &bus_block)?,
                    ShiftCell::Rep => {
                        self.put(pos_at(o, y - 1), &bus_block)?;
                        self.put(pos_at(o, y), &rblocks::repeater(toward_driver, 1))?;
                    }
                    ShiftCell::Flat => {
                        self.put(pos_at(o, y - 1), &bus_block)?;
                        self.put(pos_at(o, y), rblocks::DUST)?;
                    }
                    ShiftCell::Step | ShiftCell::Land => {
                        // THE ALTERNATION, and it FLIPS WITH DIRECTION.
                        //
                        // Descending, the step-off dust is the diagonal's
                        // UPPER end, so its support must CONDUCT (a 1y step
                        // passes down only over a conducting upper support —
                        // the diode law), while the landed dust's support is
                        // the cap sitting directly above bit n-1's in-use
                        // diagonal and must NOT cut it.
                        //
                        // Ascending, up-steps conduct over anything, so the
                        // two roles SWAP: the step-off support becomes the
                        // cap that must insulate, and the landed support is
                        // the conductor that severs the cross-bit diagonal
                        // (bit n's step-off dust and bit n-1's landed dust
                        // are 1 y apart in adjacent columns — an unintended
                        // connection, cut by the conductor above the lower).
                        //
                        // Bit 0 has nothing below to protect, so it is
                        // unconstrained: solid, per "transparency only where
                        // a diagonal must survive".
                        let insulate = bit > 0 && (kind == ShiftCell::Land) == down;
                        let support = if insulate { &transparent } else { &bus_block };
                        self.put(pos_at(o, y - 1), support)?;
                        self.put(pos_at(o, y), rblocks::DUST)?;
                    }
                }
            }
        }
        // The EXIT is wherever the plan actually ended, not where a
        // pre-computed length said it would: the caller continues from here.
        let last = cols.last().expect("a shift plan is never empty");
        Ok((since_out, pos_at(last.0, entry.1 + last.1)))
    }

    /// Plan a multi-leg corridor: a straight run per leg with a joint column
    /// at every interior corner — the same vocabulary [`Planner::plan_l`] uses
    /// for its single corner, generalized to N.
    pub(super) fn plan_chain(
        &mut self,
        chain: &[P3],
        width: u8,
        keep: &BTreeSet<P3>,
        since0: u32,
    ) -> Result<u32, String> {
        let mut since = since0;
        for (i, leg) in chain.windows(2).enumerate() {
            let (a, b) = (leg[0], leg[1]);
            let run = axis_run(a, b, width)
                .ok_or_else(|| format!("corridor leg {:?} -> {:?} is not axis-aligned", a, b))?;
            since = self.plan_run(&run, keep, since, false, false)?;
            if i + 2 < chain.len() {
                self.column(b, width)?;
                // The corner joint is one more dust cell between refreshes.
                since = since.saturating_add(1);
            }
        }
        Ok(since)
    }

    /// One L-shaped pair through `corner`.
    #[allow(clippy::too_many_arguments)]
    fn plan_l(
        &mut self,
        a: P3,
        b: P3,
        corner: P3,
        x_first: bool,
        width: u8,
        keep: &BTreeSet<P3>,
        since0: u32,
    ) -> Result<u32, String> {
        let (r1, r2) = if x_first {
            (
                RunInfo {
                    along_x: true,
                    fixed: a.2,
                    y0: a.1,
                    from: a.0,
                    to: corner.0,
                    width,
                },
                RunInfo {
                    along_x: false,
                    fixed: corner.0,
                    y0: a.1,
                    from: a.2,
                    to: b.2,
                    width,
                },
            )
        } else {
            (
                RunInfo {
                    along_x: false,
                    fixed: a.0,
                    y0: a.1,
                    from: a.2,
                    to: corner.2,
                    width,
                },
                RunInfo {
                    along_x: true,
                    fixed: corner.2,
                    y0: a.1,
                    from: a.0,
                    to: b.0,
                    width,
                },
            )
        };
        let mid = self.plan_run(&r1, keep, since0, false, false)?;
        self.column(corner, width)?;
        // The corner joint is one more dust cell between refreshes.
        self.plan_run(&r2, keep, mid.saturating_add(1), false, false)
    }

    /// A gate's electrical joint column, recorded under the gate's name.
    pub(super) fn plan_column(&mut self, gate: &str, anchor: P3, width: u8) -> Result<(), String> {
        self.cur_gate = Some((gate.to_string(), BTreeSet::new()));
        let r = self.column(anchor, width);
        if let Some((name, cells)) = self.cur_gate.take() {
            self.real.gate_cells.entry(name).or_default().extend(cells);
        }
        r
    }

    /// A dust-on-support joint column at every bit (gates and L corners).
    pub(super) fn column(&mut self, anchor: P3, width: u8) -> Result<(), String> {
        let bus_block = self.style.bus_block.clone();
        for k in 0..width {
            let p = add(anchor, (0, 2 * k as i32, 0));
            self.put(p, rblocks::DUST)?;
            self.put((p.0, p.1 - 1, p.2), &bus_block)?;
        }
        Ok(())
    }

    /// Does `other` already dip under our line at the shared column?
    /// (Its dip dust sits one level below its canonical dust level, one
    /// cell before / three after the crossing center along its own axis.)
    fn dips_at(other: &BusLayer, orun: &RunInfo, center_on_their_axis: i32) -> bool {
        let sa = orun.sign();
        let poso = |c: i32, y: i32| -> P3 {
            if orun.along_x {
                (c, y, orun.fixed)
            } else {
                (orun.fixed, y, c)
            }
        };
        let d = orun.y0 - 1;
        // The dip cells hold DUST one level down; a straight run's support
        // blocks at the same level must not count.
        other
            .fragment
            .get(&poso(center_on_their_axis - sa, d))
            .is_some_and(|b| rblocks::is_dust(b))
            || other
                .fragment
                .get(&poso(center_on_their_axis + 3 * sa, d))
                .is_some_and(|b| rblocks::is_dust(b))
    }

    /// Plan one straight run: supports + dust, refresh repeaters, forced
    /// diode repeaters for branch joins (`first_rep` right after the
    /// junction on sink branches, `last_rep` right before it on wired-OR
    /// driver branches), implicit dip-under crossings against
    /// already-routed buses, and through-bus stations where a routed bus
    /// already dips under this line.
    pub(super) fn plan_run(
        &mut self,
        run: &RunInfo,
        keep: &BTreeSet<P3>,
        since0: u32,
        first_rep: bool,
        last_rep: bool,
    ) -> Result<u32, String> {
        let sign = run.sign();
        let bus_block = self.style.bus_block.clone();
        let transparent = self.style.transparent_block.clone();
        let pos_at = |c: i32, y: i32| -> P3 {
            if run.along_x {
                (c, y, run.fixed)
            } else {
                (run.fixed, y, c)
            }
        };
        // Repeater INPUT side faces the driver.
        let toward_driver = if run.along_x {
            rblocks::facing_name(-sign, 0)
        } else {
            rblocks::facing_name(0, -sign)
        }
        .expect("axis-aligned unit step");

        // Crossings against every OTHER routed bus's perpendicular runs.
        let mut dips: Vec<i32> = Vec::new(); // centers along OUR axis
        let mut stations: Vec<i32> = Vec::new();
        for other in self.design.buses.values() {
            if Some(other.name.as_str()) == self.exclude || other.state != BusState::Routed {
                continue;
            }
            for orun in &other.runs {
                if orun.along_x == run.along_x {
                    continue; // parallel: overlap shows up as a collision
                }
                let center = orun.fixed;
                if !run.strictly_inside(center, 3) || !orun.strictly_inside(run.fixed, 3) {
                    continue;
                }
                // Two lines that cross in plan view but occupy DISJOINT
                // vertical bands never touch: no dip, no station, nothing to
                // adapt. Only an actual overlap needs the crossing tile, and
                // only then does a level/width mismatch matter.
                let ours = (run.y0 - 1, run.y0 + 2 * (run.width as i32 - 1));
                let theirs = (orun.y0 - 1, orun.y0 + 2 * (orun.width as i32 - 1));
                if theirs.1 < ours.0 || ours.1 < theirs.0 {
                    continue;
                }
                if orun.y0 != run.y0 || orun.width != run.width {
                    return Err(format!(
                        "crossing with bus `{}` at {:?}: the two stacks overlap vertically (ours \
                         y {}..={} at {} bits, theirs y {}..={} at {} bits) but do not share a \
                         level, so the dip-under tile does not apply. Give the two buses \
                         non-overlapping y bands (a `y_band` net-class rule), or make their \
                         widths and bit-0 levels match — vertical level adapters are not \
                         implemented yet",
                        other.name,
                        (run.fixed, orun.fixed),
                        ours.0,
                        ours.1,
                        run.width,
                        theirs.0,
                        theirs.1,
                        orun.width
                    ));
                }
                if Self::dips_at(other, orun, run.fixed) {
                    // They already dip under this line: WE are the through
                    // bus and pay the station (one repeater per bit).
                    stations.push(center);
                } else {
                    dips.push(center);
                    self.plan_station_amendment(other, orun, run.fixed)?;
                }
            }
        }
        dips.sort();
        dips.dedup();
        stations.sort();
        stations.dedup();
        let mut centers: Vec<i32> = dips.iter().chain(stations.iter()).copied().collect();
        centers.sort();
        for w in centers.windows(2) {
            if (w[1] - w[0]).abs() < 8 {
                return Err(format!(
                    "crossing windows at {} and {} overlap (need 8 cells of spacing)",
                    w[0], w[1]
                ));
            }
        }

        // Cell coordinates strictly between the anchors.
        let in_dip = |c: i32| {
            dips.iter()
                .any(|&cc| ((c - cc) * sign) >= -2 && ((c - cc) * sign) <= 4)
        };
        let near_dip = |c: i32| {
            dips.iter()
                .any(|&cc| ((c - cc) * sign) >= -4 && ((c - cc) * sign) <= 6)
        };
        let in_station = |c: i32| {
            stations
                .iter()
                .any(|&cc| ((c - cc) * sign) >= 0 && ((c - cc) * sign) <= 2)
        };
        let near_station = |c: i32| {
            stations
                .iter()
                .any(|&cc| ((c - cc) * sign) >= -2 && ((c - cc) * sign) <= 4)
        };

        // A kept-dust junction inside a crossing window cannot merge.
        for k in keep {
            let on_this_run = k.1 == run.y0
                && if run.along_x {
                    k.2 == run.fixed
                } else {
                    k.0 == run.fixed
                };
            if !on_this_run {
                continue;
            }
            let c = if run.along_x { k.0 } else { k.2 };
            if in_dip(c) || in_station(c) || near_dip(c) {
                return Err(format!("junction {:?} falls inside a crossing window", k));
            }
        }

        // ------------------------------------------------------------------
        // THE ELECTRICAL CHAIN, decided ONCE for the whole run.
        //
        // Every bit gets the same cell kinds at the same offsets (matched skew
        // is a requirement, not a nicety), so the refresh decision is made once
        // here from a decay ledger and then merely STAMPED per bit below.
        //
        // The chain is what the signal actually traverses, which is not the
        // same as the cells this run writes: a crossing window contributes two
        // dust cells before its own repeater and two after, and the run used to
        // skip all of them as if the window were free. Debiting them is why a
        // widened budget is safe here where a widened constant was not.
        // ------------------------------------------------------------------
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Slot {
            /// Ordinary run dust. `station_ok` = a refresh station may stand here.
            Dust { station_ok: bool },
            /// A repeater this run must emit whatever the budget says (a branch
            /// diode), or one the ledger asked for.
            Rep,
            /// A crossing window's own repeater: written by the window loops
            /// below, refreshes the chain here.
            WindowRefresh,
            /// A crossing window's block: written below, spends nothing.
            WindowBlock,
            /// A crossing window's dust: written below, spends one cell.
            WindowDust,
        }
        let window_slot = |o: i32| match o {
            0 | 2 => Slot::WindowBlock,
            1 => Slot::WindowRefresh,
            _ => Slot::WindowDust,
        };
        // What the geometry PAST this run's exit spends without refreshing (a
        // sink's form adapter). Needed before the chain, because a run that owes
        // one is allowed to refresh in a cell an unencumbered run would leave
        // alone — see `station_ok` below.
        let reserve = self.exit_reserve(pos_at(run.to, run.y0));
        let mut chain: Vec<(i32, Slot)> = Vec::new();
        {
            let mut c = run.from + sign;
            while c != run.to {
                let slot = if let Some(o) = dips
                    .iter()
                    .map(|&cc| (c - cc) * sign)
                    .find(|o| (-2..=4).contains(o))
                {
                    window_slot(o)
                } else if let Some(o) = stations
                    .iter()
                    .map(|&cc| (c - cc) * sign)
                    .find(|o| (0..=2).contains(o))
                {
                    window_slot(o)
                } else {
                    let is_first = c == run.from + sign;
                    let is_last = c == run.to - sign;
                    if (first_rep && is_first) || (last_rep && is_last) {
                        Slot::Rep
                    } else {
                        let steps_from_ends = (c - run.from).abs().min((run.to - c).abs());
                        // Stations normally keep two cells clear of both
                        // anchors. A run that OWES an exit reserve may use its
                        // last cell anyway: a short final leg into a form
                        // adapter has nowhere else to stand, and the alternative
                        // is not a tidier route but a dead word — `t3_02`'s
                        // one-cell leg out of its level shift into a 7-cell
                        // gather column is exactly that case, and it is the same
                        // placement `last_rep` already uses for branch diodes.
                        //
                        // The ENTRY side is the same problem mirrored, and it
                        // bites hardest: a leg out of a level-shift tile can
                        // arrive with the tile's whole dust cap already spent,
                        // which is more than the budget, and then the two cells
                        // it may not refresh in overspend before the first legal
                        // station. `P02_permute8` routes eight 1-bit buses
                        // through 8-level shifts and loses three vectors exactly
                        // there. So a run that arrives with no room refreshes in
                        // its FIRST cell.
                        let arrives_broke = since0 + 1 + 1 > DUST_BUDGET - CROSSING_ALLOWANCE;
                        let room = steps_from_ends >= 2
                            || (reserve > 0 && is_last)
                            || (arrives_broke && is_first);
                        let station_ok = room
                            && !keep.contains(&pos_at(c, run.y0))
                            && !near_dip(c)
                            && !near_station(c);
                        // Decide for the whole matched bundle. If dust on ANY
                        // bit would couple to foreign live redstone, every bit
                        // keeps a diode here so latency remains matched.
                        let isolation_diode = station_ok
                            && (0..run.width).any(|bit| {
                                self.dust_would_interfere(pos_at(c, run.y0 + 2 * bit as i32))
                            });
                        if isolation_diode {
                            Slot::Rep
                        } else {
                            Slot::Dust { station_ok }
                        }
                    }
                };
                chain.push((c, slot));
                c += sign;
            }
        }

        // MANDATORY TAIL per slot: how many cells AFTER this one must be
        // carried before anything could possibly refresh again — a window's
        // approach cells, the two cells at each end of the run, a kept
        // junction — plus `reserve` when the run simply ENDS with no station
        // site left, because the sink's own geometry spends that much more.
        //
        // Without this lookahead the ledger would happily spend its last cell
        // one step before a stretch it cannot legally refresh in, and the word
        // would die inside a crossing window or inside a form adapter.
        let mut tail = vec![0u32; chain.len()];
        {
            let mut acc = reserve;
            for i in (0..chain.len()).rev() {
                tail[i] = acc;
                match chain[i].1 {
                    Slot::Rep | Slot::WindowRefresh => acc = 0,
                    Slot::Dust { station_ok: true } => acc = 0,
                    Slot::Dust { station_ok: false } | Slot::WindowDust => {
                        acc = acc.saturating_add(1)
                    }
                    Slot::WindowBlock => {}
                }
            }
        }

        // Spend the budget: carry while the ledger admits it, refresh when it
        // would otherwise strand the signal. Placing each station as LATE as
        // the physics allows is what minimizes their number.
        let mut ledger = DecayLedger::entering(Carrier::Dust, since0)
            .reserving(reserve)
            .allowing(CROSSING_ALLOWANCE);
        for (i, slot) in chain.iter_mut().enumerate() {
            match slot.1 {
                Slot::WindowBlock => {}
                Slot::Rep | Slot::WindowRefresh => ledger.refresh(),
                Slot::WindowDust => ledger.carry_cell(),
                Slot::Dust { station_ok } => {
                    if station_ok && ledger.needs_station(tail[i]) {
                        slot.1 = Slot::Rep;
                        ledger.refresh();
                    } else {
                        ledger.carry_cell();
                    }
                }
            }
        }
        let since_out = ledger.spent();

        for bit in 0..run.width {
            let y = run.y0 + 2 * bit as i32;
            let d = y - 1;
            for &(c, slot) in &chain {
                match slot {
                    Slot::WindowBlock | Slot::WindowRefresh | Slot::WindowDust => continue,
                    Slot::Rep => {
                        self.put(pos_at(c, y - 1), &bus_block)?;
                        self.put(pos_at(c, y), &rblocks::repeater(toward_driver, 1))?;
                    }
                    Slot::Dust { .. } => {
                        self.put(pos_at(c, y - 1), &bus_block)?;
                        self.put(pos_at(c, y), rblocks::DUST)?;
                    }
                }
            }

            // Dip-under windows (bus8_cross.py v2 canonical tile): step
            // down, dip dust, entry block / repeater / exit block on the
            // shared column's interleaved levels, dip dust, step up.
            // Transparent supports appear ONLY at the dip's slope
            // transitions for bits > 0, where bit n-1's diagonal below
            // must survive.
            for &cc in &dips {
                let at = |o: i32, y: i32| pos_at(cc + o * sign, y);
                // o = -2 and 4: the step upper cells (conductor support —
                // the diode law — which also severs cross-bit diagonals).
                self.put(at(-2, y - 1), &bus_block)?;
                self.put(at(-2, y), rblocks::DUST)?;
                self.put(at(4, y - 1), &bus_block)?;
                self.put(at(4, y), rblocks::DUST)?;
                // o = -1 and 3: the dip dust cells; their supports sit
                // directly above bit n-1's dip dust diagonal.
                let dip_support = if bit > 0 {
                    transparent.as_str()
                } else {
                    bus_block.as_str()
                };
                self.put(at(-1, d - 1), dip_support)?;
                self.put(at(-1, d), rblocks::DUST)?;
                self.put(at(3, d - 1), dip_support)?;
                self.put(at(3, d), rblocks::DUST)?;
                // o = 0..2: the block-sandwich station at the dip level.
                self.put(at(0, d), &bus_block)?;
                self.put(at(1, d - 1), &bus_block)?;
                self.put(at(1, d), &rblocks::repeater(toward_driver, 1))?;
                self.put(at(2, d), &bus_block)?;
            }

            // Through-bus stations (the other bus dips): entry block,
            // repeater on a conductor floor, exit block — the same cells
            // the amendment would have stamped, planned first-hand.
            for &cc in &stations {
                let at = |o: i32, y: i32| pos_at(cc + o * sign, y);
                self.put(at(0, y), &bus_block)?;
                self.put(at(1, y - 1), &bus_block)?;
                self.put(at(1, y), &rblocks::repeater(toward_driver, 1))?;
                self.put(at(2, y), &bus_block)?;
            }
        }
        if let Some(seg) = self.cur_seg.as_mut() {
            seg.runs.push(run.clone());
        }
        Ok(since_out)
    }

    /// The station upgrade a crossing stamps into the THROUGH bus at the
    /// crossing column: its plain dust run over o = 0..2 becomes entry
    /// block / repeater / exit block (the crossed bus pays one repeater
    /// per bit, doubling as its refresh).
    fn plan_station_amendment(
        &mut self,
        other: &BusLayer,
        orun: &RunInfo,
        center: i32,
    ) -> Result<(), String> {
        let sa = orun.sign();
        let toward_driver = if orun.along_x {
            rblocks::facing_name(-sa, 0)
        } else {
            rblocks::facing_name(0, -sa)
        }
        .expect("axis-aligned unit step");
        let pos_at = |c: i32, y: i32| -> P3 {
            if orun.along_x {
                (c, y, orun.fixed)
            } else {
                (orun.fixed, y, c)
            }
        };
        let mut removals = Vec::new();
        let mut additions = BTreeMap::new();
        for bit in 0..orun.width {
            let y = orun.y0 + 2 * bit as i32;
            for o in 0..=2 {
                let c = center + o * sa;
                // Vacate the through bus's dust + support at the station.
                for p in [pos_at(c, y), pos_at(c, y - 1)] {
                    if other.fragment.contains_key(&p) {
                        removals.push(p);
                    }
                }
            }
            let bus_block = other.style.bus_block.clone();
            // Entry block (floats: it is also the cap severing every read
            // to/from the dipping bus one level down), repeater on a
            // conductor floor, exit block (fresh 15).
            additions.insert(pos_at(center, y), bus_block.clone());
            additions.insert(pos_at(center + sa, y - 1), bus_block.clone());
            additions.insert(pos_at(center + sa, y), rblocks::repeater(toward_driver, 1));
            additions.insert(pos_at(center + 2 * sa, y), bus_block);
        }
        self.vacated.extend(removals.iter().copied());
        self.real
            .amendments
            .push((other.name.clone(), removals, additions));
        Ok(())
    }
}

