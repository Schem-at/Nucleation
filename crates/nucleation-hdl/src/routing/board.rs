//! High-level 3D board-level redstone router with strength-exact 15-block repeater spacing,
//! target-block compact redirects/inverters, wave-timing equalization, and integrated DRC.

use crate::{
    hardware::Point,
    pla::{repeater, DUST, LEVER_OFF},
    HdlError, Tile,
};

use super::drc::{check_crosstalk, BoardPlanner, CrosstalkIssue};
use super::timing::{NetTiming, TimingBudget};
use super::vertical::{
    check_run, check_world, glass_tower_up, glow_riser_up, spiral_drop_down, Dir, TowerEndpoints,
};

/// Direction of the two arms of a center-fed or center-collected bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArmFlow {
    /// Feed the taps from a common central source.
    Distribute,
    /// Drain isolated tap signals toward a common central output.
    Collect,
}

impl BoardRouter {
    /// Attach mirrored X arms to a central dust contact. Returns the usable
    /// tap positions in increasing X order. With Distribute, sense the solid
    /// support of each tap. With Collect, inject through isolated repeaters.
    /// The caller provides the central contact and its feed or drain.
    ///
    /// Atomic: if any placement fails, all blocks written by this call are rolled back.
    pub fn mirrored_arms(
        &mut self,
        (x, y, z): Point,
        taps_per_side: usize,
        flow: ArmFlow,
        supports: [&str; 2],
    ) -> Result<Vec<Point>, HdlError> {
        let length = i32::try_from(taps_per_side).ok()
            .and_then(|n| n.checked_mul(2)).filter(|n| *n > 0)
            .ok_or_else(|| err("invalid mirrored arm length"))?;
        if x.checked_add(length).is_none() || x.checked_sub(length).is_none() || y == i32::MIN {
            return Err(err("mirrored arm exceeds coordinate range"));
        }
        let mut txn = EditTxn::begin(self);
        let mut taps = Vec::new();
        for (dx, support) in [(-1, supports[0]), (1, supports[1])] {
            let direction = if flow == ArmFlow::Distribute { dx } else { -dx };
            let buffer = repeater(if direction < 0 { "east" } else { "west" });
            // Each segment has a driver and 15 dust. Drivers never occupy taps.
            for step in 1..=length {
                let p = (x + dx * step, y, z);
                txn.put((p.0, y - 1, z), support)?;
                txn.put(p, if step % 16 == 1 { &buffer } else { DUST })?;
                if step % 2 == 0 {
                    taps.push(p);
                }
            }
        }
        taps[..taps_per_side].reverse();
        txn.commit();
        Ok(taps)
    }
}

/// Lightweight RAII journal for atomic multi-block edits on [`BoardRouter`].
/// Records only modified cells, labels, and timing entries so successful routes
/// incur `O(steps)` overhead with zero full-tile cloning, while any error
/// automatically restores the exact pre-call board state on drop.
struct EditTxn<'a> {
    router: &'a mut BoardRouter,
    cells: Vec<(Point, Option<String>)>,
    labels: Vec<(Point, Option<String>)>,
    timings: Vec<(String, Option<NetTiming>)>,
    committed: bool,
}

impl<'a> EditTxn<'a> {
    fn begin(router: &'a mut BoardRouter) -> Self {
        Self {
            router,
            cells: Vec::new(),
            labels: Vec::new(),
            timings: Vec::new(),
            committed: false,
        }
    }

    fn commit(mut self) {
        self.committed = true;
    }

    fn put(&mut self, p: Point, block: &str) -> Result<(), HdlError> {
        check_world(&[p])?;
        if let Some(prev) = self.router.tile.build.cells.get(&p) {
            return Err(err(format!("collision at {p:?}: {prev} vs {block}")));
        }
        let prev = self.router.tile.build.cells.insert(p, block.to_owned());
        self.cells.push((p, prev));
        Ok(())
    }

    fn set_cell(&mut self, p: Point, block: String) {
        let prev = self.router.tile.build.cells.insert(p, block);
        self.cells.push((p, prev));
    }

    fn set_label(&mut self, p: Point, label: String) {
        let prev = self.router.tile.build.labels.insert(p, label);
        self.labels.push((p, prev));
    }

    fn on_auto(&mut self, p: Point, block: &str) -> Result<(), HdlError> {
        check_world(&[p])?;
        let floor = self.router.safe_floor(p, p, p);
        self.put((p.0, p.1 - 1, p.2), floor)?;
        self.put(p, block)
    }

    fn replace(&mut self, p: Point, block: &str) -> Result<(), HdlError> {
        check_world(&[p])?;
        let old = match self.router.tile.build.cells.get(&p) {
            None => return Err(err(format!("missing lever at {p:?}"))),
            Some(old) if !old.starts_with("minecraft:lever") => {
                return Err(err(format!("unexpected {old} at {p:?}")));
            }
            Some(_) => self.router.tile.build.cells.remove(&p),
        };
        self.cells.push((p, old));
        let (x, y, z) = p;
        let floor_pos = (x, y - 1, z);
        if !self.router.tile.build.cells.contains_key(&floor_pos) {
            let floor = self.router.safe_floor(p, p, p);
            let prev = self
                .router
                .tile
                .build
                .cells
                .insert(floor_pos, floor.to_owned());
            self.cells.push((floor_pos, prev));
        }
        self.put(p, block)
    }

    fn record_timing(&mut self, timing: NetTiming) {
        let name = timing.name.clone();
        let prev = self.router.timing.record_prev(timing);
        self.timings.push((name, prev));
    }

    fn path_with_taps(
        &mut self,
        name: &str,
        points: &[Point],
        first: bool,
        last: bool,
        span: usize,
        taps: &[Point],
        source_strength: Option<u8>,
    ) -> Result<NetTiming, HdlError> {
        if matches!(source_strength, Some(0 | 16..)) {
            return Err(err("source_strength must be 1..=15"));
        }
        if points.is_empty() {
            return Err(err(format!("empty path {name}")));
        }
        if span == 0 || span > 15 {
            return Err(err(format!(
                "invalid span {span} for {name} (must be 1..=15)"
            )));
        }

        check_run(name, points)?;
        let mut steps = vec![points[0]];
        for pair in points.windows(2) {
            let [(x, y, z), (a, b, c)] = [pair[0], pair[1]];
            let n = (x - a).abs() + (z - c).abs();
            if (x != a && z != c) || (b - y).abs() > n {
                return Err(err(format!("diagonal or steep segment in {name}: {pair:?}")));
            }
            for j in 1..=n {
                steps.push((
                    x + (a - x).signum() * j,
                    y + (b - y).signum() * j.min((b - y).abs()),
                    z + (c - z).signum() * j,
                ));
            }
        }

        let reserved: std::collections::BTreeSet<_> = taps.iter().copied().collect();
        if !reserved.is_empty() {
            let interior: std::collections::BTreeSet<_> = steps
                .iter()
                .skip(1)
                .take(steps.len().saturating_sub(2))
                .copied()
                .collect();
            if let Some(tap) = reserved.difference(&interior).next() {
                return Err(err(format!("tap {tap:?} is not inside path {name}")));
            }
            if first && reserved.contains(&steps[1]) {
                return Err(err(format!(
                    "tap conflicts with first repeater of {name}"
                )));
            }
        }
        if steps.len() == 1 {
            let timing = NetTiming::new(name, 0, 0, 0, 0);
            self.record_timing(timing.clone());
            return Ok(timing);
        }

        // Guard against accidentally tapping sideways off an existing repeater or comparator.
        let p0 = steps[0];
        if let Some(cell) = self.router.tile.build.cells.get(&p0) {
            if cell.starts_with("minecraft:repeater[") || cell.starts_with("minecraft:comparator[")
            {
                if steps[1].1 != p0.1 {
                    return Err(err(format!(
                        "add a flat lead after {cell} at {p0:?} before the stair in {name}"
                    )));
                }
                let want = format!("facing={}", face(p0, steps[1]));
                if !cell.contains(&want) {
                    return Err(err(format!(
                        "sideways tap off {cell} at {p0:?} for {name} (want {want})"
                    )));
                }
            }
        }

        // Precompute which steps are geometrically valid flat-straight repeater slots.
        // When `last == false`, keep the terminal cell as readable dust (never a repeater).
        let mut is_rep_slot = vec![false; steps.len()];
        for j in 1..steps.len() {
            let prev = steps[j - 1];
            let p = steps[j];
            let end = j + 1 == steps.len();
            let next = if end { p } else { steps[j + 1] };
            let straight = end || face(prev, p) == face(p, next);
            let flat = prev.1 == p.1 && next.1 == p.1;
            is_rep_slot[j] = flat && straight && (!end || last) && !reserved.contains(&p);
        }

        // If `steps[0]` is already a dust cell (e.g. a tower exit at ss=15), `steps[1]` will
        // start at ss=14 (`age = 2`). Otherwise (`lever`, `repeater`, etc.), `steps[1]` starts at ss=15 (`age = 1`).
        let mut age: usize = if let Some(strength) = source_strength {
            16 - usize::from(strength)
        } else if self
            .router
            .tile
            .build
            .cells
            .get(&p0)
            .is_some_and(|c| c.starts_with("minecraft:redstone_wire"))
        {
            1
        } else {
            0
        };

        let mut rep_count: usize = 0;

        for j in 1..steps.len() {
            let p = steps[j];
            let prev = steps[j - 1];
            let end = j + 1 == steps.len();
            let next = if end { p } else { steps[j + 1] };
            let straight = end || face(prev, p) == face(p, next);
            let flat = prev.1 == p.1 && next.1 == p.1;
            let drive = (j == 1 && first) || (end && last);

            if drive && (!flat || !straight) {
                return Err(err(format!("no straight flat lead for {name} at {p:?}")));
            }

            // Look ahead to the next valid repeater slot so corners and stairs are never starved.
            let must_refresh_before_obstacle = if !drive && is_rep_slot[j] {
                if let Some(next_slot) = (j + 1..steps.len()).find(|&k| is_rep_slot[k]) {
                    // Dust on `j..next_slot` ends at `next_slot - 1` with `age + (next_slot - j)`.
                    // That dust must remain >= 1 (`age <= 15`) to fire the repeater at `next_slot`.
                    age + (next_slot - j) > 15
                } else {
                    // No further repeater slots before the terminal dust cell `steps[steps.len() - 1]`.
                    age + (steps.len() - j) > 15
                }
            } else {
                false
            };

            let place_rep =
                drive || (is_rep_slot[j] && (age >= span || must_refresh_before_obstacle));

            let block = if place_rep {
                age = 0;
                rep_count += 1;
                repeater(face(prev, p))
            } else {
                age += 1;
                if age > 15 {
                    return Err(err(format!("wire {name} exceeded strength 15 at {p:?}")));
                }
                self.set_label(p, name.to_owned());
                DUST.to_owned()
            };

            if end
                && last
                && self
                    .router
                    .tile
                    .build
                    .cells
                    .get(&p)
                    .is_some_and(|s| s.starts_with("minecraft:lever"))
            {
                self.replace(p, &block)?;
            } else {
                let floor = self.router.safe_floor(p, prev, next);
                self.put((p.0, p.1 - 1, p.2), floor)?;
                self.put(p, &block)?;
            }
        }

        let timing = NetTiming::new(
            name,
            rep_count,
            0,
            steps.len() - 1,
            (rep_count as u32) * 2,
        );
        self.record_timing(timing.clone());
        Ok(timing)
    }
}

impl Drop for EditTxn<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        for (p, prev) in self.cells.drain(..).rev() {
            match prev {
                Some(block) => {
                    self.router.tile.build.cells.insert(p, block);
                }
                None => {
                    self.router.tile.build.cells.remove(&p);
                }
            }
        }
        for (p, prev) in self.labels.drain(..).rev() {
            match prev {
                Some(label) => {
                    self.router.tile.build.labels.insert(p, label);
                }
                None => {
                    self.router.tile.build.labels.remove(&p);
                }
            }
        }
        for (name, prev) in self.timings.drain(..).rev() {
            self.router.timing.restore(&name, prev);
        }
    }
}

/// Conductive concrete floor block used under downward steps and solid support cells.
pub const FLOOR: &str = "minecraft:light_gray_concrete";
/// Transparent support for electrical isolation and clearance above climbing dust.
pub const GLASS: &str = "minecraft:glass";
/// Non-conductive glowstone block used in alternating 2×1 vertical risers.
pub const GLOWSTONE: &str = "minecraft:glowstone";
/// Conductive solid block used in torch stacks and strongly powered hubs.
pub const SOLID: &str = "minecraft:orange_concrete";
/// Target block state (`minecraft:target[power=0]`) for zero-stub dust redirection.
pub const TARGET: &str = "minecraft:target[power=0]";
/// Default strength-exact dust span (`14` dust cells = signal strength `15..=2`, placing a
/// repeater on the 15th step before strength drops to 0).
pub const DEFAULT_SPAN: usize = 14;

fn err(msg: impl Into<String>) -> HdlError {
    HdlError::Layout(msg.into())
}

fn face(a: Point, b: Point) -> &'static str {
    match (b.0 - a.0, b.2 - a.2) {
        (1, 0) => "west",
        (-1, 0) => "east",
        (0, 1) => "north",
        (0, -1) => "south",
        _ => unreachable!("non-cardinal step from {a:?} to {b:?}"),
    }
}

/// Construct a Minecraft repeater block state with explicit `delay` (`1..=4` redstone ticks,
/// i.e., `2..=8` game ticks).
pub fn repeater_delay(input_from: &str, delay: u8) -> String {
    let d = delay.clamp(1, 4);
    format!("minecraft:repeater[facing={input_from},delay={d},locked=false,powered=false]")
}

/// Mirror a [`Tile`] along X (`x = -1`) and/or Z (`z = -1`), updating block coordinates,
/// directional block properties (`facing=` and wire side connections), wire labels,
/// comparator outputs, and input/output bus contacts.
pub fn mirror(mut tile: Tile, x: i32, z: i32) -> Tile {
    let map = |(a, y, b): Point| (a * x, y, b * z);
    let swap = |s: String, a: &str, b: &str| s.replace(a, "@@").replace(b, a).replace("@@", b);
    tile.build.cells = tile
        .build
        .cells
        .into_iter()
        .map(|(p, mut s)| {
            if x < 0 {
                s = swap(s, "facing=west", "facing=east");
                if s.starts_with("minecraft:redstone_wire[") {
                    s = swap_wire_props(&s, "west", "east");
                }
            }
            if z < 0 {
                s = swap(s, "facing=north", "facing=south");
                if s.starts_with("minecraft:redstone_wire[") {
                    s = swap_wire_props(&s, "north", "south");
                }
            }
            (map(p), s)
        })
        .collect();
    tile.build.labels = tile
        .build
        .labels
        .into_iter()
        .map(|(p, l)| (map(p), l))
        .collect();
    tile.build.comparator_outputs = tile
        .build
        .comparator_outputs
        .into_iter()
        .map(|(p, l)| (map(p), l))
        .collect();
    for p in tile
        .inputs
        .values_mut()
        .chain(tile.outputs.values_mut())
        .flatten()
    {
        *p = map(*p);
    }
    tile
}

fn swap_wire_props(state: &str, a: &str, b: &str) -> String {
    let Some((prefix, rest)) = state.split_once('[') else {
        return state.to_owned();
    };
    let Some(inner) = rest.strip_suffix(']') else {
        return state.to_owned();
    };
    let mut pairs: Vec<(&str, &str)> = inner
        .split(',')
        .filter_map(|kv| kv.split_once('='))
        .collect();
    let idx_a = pairs.iter().position(|&(k, _)| k == a);
    let idx_b = pairs.iter().position(|&(k, _)| k == b);
    if let (Some(ia), Some(ib)) = (idx_a, idx_b) {
        let va = pairs[ia].1;
        pairs[ia].1 = pairs[ib].1;
        pairs[ib].1 = va;
    }
    let body: Vec<String> = pairs.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("{prefix}[{}]", body.join(","))
}

fn parse_repeater(state: &str) -> Option<(&str, u8)> {
    let rest = state.strip_prefix("minecraft:repeater[")?.strip_suffix(']')?;
    let mut facing = None;
    let mut delay = None;
    for kv in rest.split(',') {
        let (k, v) = kv.split_once('=')?;
        match k {
            "facing" => facing = Some(v),
            "delay" => delay = v.parse::<u8>().ok(),
            _ => {}
        }
    }
    Some((facing?, delay?))
}

/// High-level 3D board-level redstone router wrapping a [`Tile`], [`TimingBudget`], and
/// [`BoardPlanner`].
#[derive(Clone, Default)]
pub struct BoardRouter {
    /// Underlying physical tile being authored.
    pub tile: Tile,
    /// Cumulative timing budget for all routed nets and vertical towers.
    pub timing: TimingBudget,
    /// 3D floorplan tracker for placed child regions.
    pub planner: BoardPlanner,
}

impl BoardRouter {
    /// Create an empty [`BoardRouter`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Wrap an existing [`Tile`] in a [`BoardRouter`].
    pub fn from_tile(tile: Tile) -> Self {
        Self {
            tile,
            timing: TimingBudget::new(),
            planner: BoardPlanner::new(),
        }
    }

    /// Consume the router and return the completed [`Tile`].
    pub fn into_tile(self) -> Tile {
        self.tile
    }

    /// Mirror a [`Tile`] along X (`x = -1`) and/or Z (`z = -1`).
    pub fn mirror(tile: Tile, x: i32, z: i32) -> Tile {
        mirror(tile, x, z)
    }

    /// Place a child [`Tile`] at `offset`, qualifying ports/labels as `instance.*` and
    /// recording its bounding box in [`Self::planner`].
    pub fn place(&mut self, instance: &str, child: &Tile, offset: Point) -> Result<(), HdlError> {
        self.tile.place(instance, child, offset)?;
        self.planner.record_tile(instance, child, offset);
        Ok(())
    }

    /// Insert a single block at `p`, failing on collision.
    pub fn put(&mut self, p: Point, block: &str) -> Result<(), HdlError> {
        check_world(&[p])?;
        if let Some(prev) = self.tile.build.cells.get(&p) {
            return Err(err(format!("collision at {p:?}: {prev} vs {block}")));
        }
        self.tile.build.cells.insert(p, block.to_owned());
        Ok(())
    }

    /// Place `block` at `(x, y, z)` on an explicitly requested [`GLASS`] floor at `(x, y - 1, z)`.
    /// Atomic: rolls back the floor block if placing `block` fails.
    pub fn on(&mut self, (x, y, z): Point, block: &str) -> Result<(), HdlError> {
        check_world(&[(x, y, z)])?;
        let mut txn = EditTxn::begin(self);
        txn.put((x, y - 1, z), GLASS)?;
        txn.put((x, y, z), block)?;
        txn.commit();
        Ok(())
    }

    /// Place `block` at `(x, y, z)` on a conductive [`FLOOR`] at `(x, y - 1, z)`.
    /// Atomic: rolls back the floor block if placing `block` fails.
    pub fn on_solid(&mut self, (x, y, z): Point, block: &str) -> Result<(), HdlError> {
        check_world(&[(x, y, z)])?;
        let mut txn = EditTxn::begin(self);
        txn.put((x, y - 1, z), FLOOR)?;
        txn.put((x, y, z), block)?;
        txn.commit();
        Ok(())
    }

    /// Place a flat component on concrete unless the wiring below needs isolation or headroom.
    /// Atomic: rolls back the floor block if placing `block` fails.
    pub fn on_auto(&mut self, p: Point, block: &str) -> Result<(), HdlError> {
        let mut txn = EditTxn::begin(self);
        txn.on_auto(p, block)?;
        txn.commit();
        Ok(())
    }

    /// Place an input lever with automatic support and register its pin.
    pub fn input(&mut self, name: &str, p: Point) -> Result<(), HdlError> {
        self.on_auto(p, LEVER_OFF)?;
        self.tile.inputs.entry(name.to_owned()).or_default().push(p);
        Ok(())
    }

    /// Register an existing dust contact `p` on `tile.outputs[name]`.
    pub fn output(&mut self, name: &str, p: Point) {
        self.tile
            .outputs
            .entry(name.to_owned())
            .or_default()
            .push(p);
    }

    /// Place a delay-1 repeater with automatic support at `p` with `facing={dir}`.
    pub fn rep(&mut self, p: Point, dir: &str) -> Result<(), HdlError> {
        self.on_auto(p, &repeater(dir))
    }

    /// Place a repeater with custom `delay` (`1..=4`) with automatic support at `p` with `facing={dir}`.
    pub fn rep_delay(&mut self, p: Point, dir: &str, delay: u8) -> Result<(), HdlError> {
        self.on_auto(p, &repeater_delay(dir, delay))
    }

    /// Replace an existing `minecraft:lever` at `p` with `block`, ensuring a floor block exists.
    /// Atomic: rolls back on error.
    pub fn replace(&mut self, p: Point, block: &str) -> Result<(), HdlError> {
        let mut txn = EditTxn::begin(self);
        txn.replace(p, block)?;
        txn.commit();
        Ok(())
    }

    /// Use concrete on ordinary runs and stairs. Preserve nonconductive
    /// supports over ascending dust and at potential electrical couplings.
    pub(super) fn safe_floor(&self, p: Point, prev: Point, next: Point) -> &'static str {
        if next.1 < p.1 {
            return FLOOR;
        }
        let f = (p.0, p.1 - 1, p.2);
        let cells = &self.tile.build.cells;
        // 1. Redstone torch directly under the floor would strongly power a solid block.
        if let Some(below) = cells.get(&(f.0, f.1 - 1, f.2)) {
            if below.contains("redstone_torch") || below.contains("redstone_wall_torch") {
                return GLASS;
            }
            // 2. Dust directly below that climbs diagonally onto an adjacent cell at f.1 would be cut by solid FLOOR.
            if below.starts_with("minecraft:redstone_wire") {
                for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    if cells
                        .get(&(f.0 + dx, f.1, f.2 + dz))
                        .is_some_and(|s| s.starts_with("minecraft:redstone_wire"))
                    {
                        return GLASS;
                    }
                }
            }
        }
        // 3. Any redstone component horizontally adjacent to the floor cell `f` on the same Y level
        //    could couple with a weakly-powered solid block.
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let neighbor = (f.0 + dx, f.1, f.2 + dz);
            // On a normal ascending staircase the lower step is the same net.
            if neighbor == prev {
                continue;
            }
            if let Some(adj) = cells.get(&neighbor) {
                if adj.starts_with("minecraft:redstone_wire")
                    || adj.starts_with("minecraft:repeater")
                    || adj.starts_with("minecraft:comparator")
                    || adj.contains("redstone_torch")
                    || adj.contains("redstone_wall_torch")
                    || adj.starts_with("minecraft:lever")
                    || adj.starts_with("minecraft:redstone_lamp")
                    || adj.contains("piston")
                    || adj.starts_with("minecraft:observer")
                {
                    return GLASS;
                }
            }
        }
        FLOOR
    }

    /// Route a 3D Manhattan + 1:1 stair path using strength-exact **15-block repeater spacing**
    /// (`DEFAULT_SPAN = 14`, i.e., 14 dust cells `ss 15..=2` followed by a repeater on step 15),
    /// recording its [`NetTiming`] into [`Self::timing`].
    pub fn path(
        &mut self,
        name: &str,
        points: &[Point],
        first: bool,
        last: bool,
    ) -> Result<NetTiming, HdlError> {
        self.path_with_span(name, points, first, last, DEFAULT_SPAN)
    }

    /// Route a 3D path with a custom maximum dust span between repeaters (`span <= 14`),
    /// using exact lookahead across corners and stairs so signal strength never drops to 0.
    pub fn path_with_span(
        &mut self,
        name: &str,
        points: &[Point],
        first: bool,
        last: bool,
        span: usize,
    ) -> Result<NetTiming, HdlError> {
        self.path_with_taps(name, points, first, last, span, &[], None)
    }

    /// Reserve interior junctions as dust. A known source dust strength (1..=15)
    /// includes the source cell itself. Plan refreshes before corners and taps.
    ///
    /// Atomic: if any step fails (collision, strength decay, invalid lead, etc.),
    /// all cells, labels, and timing entries touched by this call are rolled back.
    pub fn path_with_taps(
        &mut self,
        name: &str,
        points: &[Point],
        first: bool,
        last: bool,
        span: usize,
        taps: &[Point],
        source_strength: Option<u8>,
    ) -> Result<NetTiming, HdlError> {
        let mut txn = EditTxn::begin(self);
        let timing = txn.path_with_taps(name, points, first, last, span, taps, source_strength)?;
        txn.commit();
        Ok(timing)
    }

    /// Route an N-bit parallel bus along per-bit 3D waypoint lists using strength-exact
    /// 15-block repeater spacing, recording each bit's [`NetTiming`] as `{prefix}_{bit}`
    /// and returning the vector of per-bit timings.
    ///
    /// Atomic: if any bit fails, all previously routed bits in this call are rolled back.
    pub fn route_bus(
        &mut self,
        prefix: &str,
        bit_paths: &[Vec<Point>],
        first: bool,
        last: bool,
    ) -> Result<Vec<NetTiming>, HdlError> {
        let mut txn = EditTxn::begin(self);
        let mut timings = Vec::with_capacity(bit_paths.len());
        for (bit, pts) in bit_paths.iter().enumerate() {
            let label = format!("{prefix}_{bit}");
            timings.push(txn.path_with_taps(
                &label,
                pts,
                first,
                last,
                DEFAULT_SPAN,
                &[],
                None,
            )?);
        }
        txn.commit();
        Ok(timings)
    }

    /// Wire-OR a branch onto an existing `DUST` cell `target` using strength-exact 15-block
    /// spacing. `points` must end 1 block adjacent to `target` along the entry direction so
    /// the final repeater drives `target`.
    pub fn or_into(
        &mut self,
        name: &str,
        points: &[Point],
        target: Point,
    ) -> Result<NetTiming, HdlError> {
        if !self
            .tile
            .build
            .cells
            .get(&target)
            .is_some_and(|s| s.starts_with("minecraft:redstone_wire"))
        {
            return Err(err(format!(
                "or_into {name}: target {target:?} is {:?}, expected dust",
                self.tile.build.cells.get(&target)
            )));
        }
        self.path(name, points, true, true)
    }

    /// Compact target-block redirect corner (`minecraft:target[power=0]`):
    ///
    /// Drives dust at `approach` into a `target` block at `target_pos` (which automatically
    /// redirects adjacent or passing dust without needing a stub) and extracts a clean
    /// power-15 signal through a delay-1 repeater toward `out_dir`.
    ///
    /// If `approach` already contains dust (e.g., tapping a passing bus), it is reused without
    /// collision; otherwise dust is placed on [`GLASS`] at `approach`.
    /// Returns the power-15 output dust coordinate (`target_pos + 2 * out_dir`).
    pub fn target_corner(
        &mut self,
        name: &str,
        approach: Point,
        target_pos: Point,
        out_dir: Dir,
    ) -> Result<Point, HdlError> {
        let dist = (target_pos.0 - approach.0).abs() + (target_pos.2 - approach.2).abs();
        if approach.1 != target_pos.1 || dist != 1 {
            return Err(err(format!(
                "target_corner {name}: approach {approach:?} must be horizontally adjacent to target {target_pos:?}"
            )));
        }
        let (odx, odz) = out_dir.delta();
        let rep_pos = (target_pos.0 + odx, target_pos.1, target_pos.2 + odz);
        if rep_pos == approach {
            return Err(err(format!(
                "target_corner {name}: out_dir {out_dir:?} points back into approach {approach:?}"
            )));
        }

        let mut txn = EditTxn::begin(self);
        if !txn
            .router
            .tile
            .build
            .cells
            .get(&approach)
            .is_some_and(|s| s.starts_with("minecraft:redstone_wire"))
        {
            txn.on_auto(approach, DUST)?;
            txn.set_label(approach, name.to_owned());
        }
        txn.put(target_pos, TARGET)?;
        txn.on_auto(rep_pos, &repeater(out_dir.repeater_toward()))?;
        let out_pos = (target_pos.0 + 2 * odx, target_pos.1, target_pos.2 + 2 * odz);
        txn.on_auto(out_pos, DUST)?;
        txn.set_label(out_pos, name.to_owned());

        txn.record_timing(NetTiming::new(name, 1, 0, 3, 2));
        txn.commit();
        Ok(out_pos)
    }

    /// Compact target-block inverter (`minecraft:target[power=0]` + wall torch):
    ///
    /// Places a `target` block at `target_pos` adjacent to `dust_pos` (cleanly pulling even a
    /// straight passing bus into the inverter with zero stub) and mounts a redstone wall torch
    /// on the `torch_dir` face of `target_pos`, followed by a readable inverted output dust cell.
    ///
    /// If `dust_pos` already contains dust, it is reused without collision; otherwise dust is
    /// placed on [`GLASS`] at `dust_pos`.
    /// Returns the inverted output dust coordinate (`target_pos + 2 * torch_dir`).
    pub fn target_invert(
        &mut self,
        name: &str,
        dust_pos: Point,
        target_pos: Point,
        torch_dir: Dir,
    ) -> Result<Point, HdlError> {
        let dist = (target_pos.0 - dust_pos.0).abs() + (target_pos.2 - dust_pos.2).abs();
        if dust_pos.1 != target_pos.1 || dist != 1 {
            return Err(err(format!(
                "target_invert {name}: dust_pos {dust_pos:?} must be horizontally adjacent to target {target_pos:?}"
            )));
        }
        let (tdx, tdz) = torch_dir.delta();
        let torch_pos = (target_pos.0 + tdx, target_pos.1, target_pos.2 + tdz);
        if torch_pos == dust_pos {
            return Err(err(format!(
                "target_invert {name}: torch_dir {torch_dir:?} collides with dust_pos {dust_pos:?}"
            )));
        }

        let mut txn = EditTxn::begin(self);
        if !txn
            .router
            .tile
            .build
            .cells
            .get(&dust_pos)
            .is_some_and(|s| s.starts_with("minecraft:redstone_wire"))
        {
            txn.on_auto(dust_pos, DUST)?;
            txn.set_label(dust_pos, name.to_owned());
        }
        txn.put(target_pos, TARGET)?;
        let torch_state = format!(
            "minecraft:redstone_wall_torch[facing={},lit=true]",
            torch_dir.wall_torch_facing()
        );
        txn.put(torch_pos, &torch_state)?;
        let out_pos = (torch_pos.0 + tdx, torch_pos.1, torch_pos.2 + tdz);
        txn.on_auto(out_pos, DUST)?;
        txn.set_label(out_pos, name.to_owned());

        txn.record_timing(NetTiming::new(name, 0, 1, 3, 2));
        txn.commit();
        Ok(out_pos)
    }

    /// Wave-timing delay equalization on an existing flat straight segment starting at `start`
    /// and advancing along cardinal unit step `(dx, dz)`.
    ///
    /// Rounds `extra_gt` to the nearest even number of game ticks, then optimally upgrades
    /// existing collinear repeaters and/or replaces straight dust cells with `delay=4/3/2/1`
    /// repeaters to add that exact delay. Updates [`Self::timing`] if the segment's net label
    /// is tracked and returns the actual added delay in game ticks.
    pub fn equalize_delay(
        &mut self,
        start: Point,
        dx: i32,
        dz: i32,
        extra_gt: u32,
    ) -> Result<u32, HdlError> {
        let dir = Dir::from_delta(dx, dz)
            .ok_or_else(|| err(format!("equalize_delay: invalid step ({dx}, {dz})")))?;
        check_world(&[start])?;
        let target_gt = extra_gt
            .checked_next_multiple_of(2)
            .ok_or_else(|| err(format!("equalize_delay: {extra_gt} gt is out of range")))?;
        if target_gt == 0 {
            return Ok(0);
        }
        let want_facing = dir.repeater_toward();

        // Walk forward along the flat straight segment collecting upgradeable repeaters and
        // safe interior straight dust cells.
        let mut cur = start;
        let mut existing_reps: Vec<(Point, u8)> = Vec::new();
        let mut dust_slots: Vec<Point> = Vec::new();
        let mut net_label: Option<String> = None;

        // Guard against infinite loops; no single straight run exceeds 4096 blocks.
        for _ in 0..4096 {
            let Some(state) = self.tile.build.cells.get(&cur) else {
                break;
            };
            if let Some((f, dl)) = parse_repeater(state) {
                if f != want_facing {
                    break;
                }
                if dl < 4 {
                    existing_reps.push((cur, dl));
                }
            } else if state.starts_with("minecraft:redstone_wire") {
                if net_label.is_none() {
                    net_label = self.tile.build.labels.get(&cur).cloned();
                }
                let next = (cur.0 + dx, cur.1, cur.2 + dz);
                let has_flat_next = self.tile.build.cells.get(&next).is_some_and(|ns| {
                    ns.starts_with("minecraft:redstone_wire")
                        || parse_repeater(ns).is_some_and(|(f, _)| f == want_facing)
                });
                let has_floor = self
                    .tile
                    .build
                    .cells
                    .contains_key(&(cur.0, cur.1 - 1, cur.2));
                // Do not replace a corner/junction dust cell that has perpendicular dust or target neighbors.
                let perp_a = (cur.0 - dz, cur.1, cur.2 + dx);
                let perp_b = (cur.0 + dz, cur.1, cur.2 - dx);
                let has_perp = [perp_a, perp_b].into_iter().any(|pp| {
                    self.tile.build.cells.get(&pp).is_some_and(|ps| {
                        ps.starts_with("minecraft:redstone_wire")
                            || ps.starts_with("minecraft:target")
                    })
                });
                if has_flat_next && has_floor && !has_perp {
                    dust_slots.push(cur);
                }
            } else {
                break;
            }
            cur = (cur.0 + dx, cur.1, cur.2 + dz);
        }

        // Check total available capacity (`2 * (4 - d)` per existing repeater + `8` per dust slot).
        let cap_reps: u32 = existing_reps.iter().map(|&(_, d)| u32::from(4 - d) * 2).sum();
        let cap_dust: u32 = (dust_slots.len() as u32) * 8;
        if cap_reps + cap_dust < target_gt {
            return Err(err(format!(
                "equalize_delay at {start:?} ({dx},{dz}): need {target_gt} gt but segment only holds {} gt ({} dust slots, {} upgradeable repeaters)",
                cap_reps + cap_dust,
                dust_slots.len(),
                existing_reps.len()
            )));
        }

        let mut rem_rt = target_gt / 2; // remaining delay in redstone ticks (1 rt = 2 gt)
        let mut added_repeaters: usize = 0;

        // 1. First upgrade any existing repeaters on the segment (adds delay at zero block/repeater cost).
        for (p, cur_delay) in existing_reps {
            if rem_rt == 0 {
                break;
            }
            let headroom = u32::from(4 - cur_delay);
            let add = rem_rt.min(headroom);
            let new_delay = cur_delay + (add as u8);
            self.tile
                .build
                .cells
                .insert(p, repeater_delay(want_facing, new_delay));
            rem_rt -= add;
        }

        // 2. Greedily place `delay=4/3/2/1` repeaters onto safe straight dust cells.
        for p in dust_slots {
            if rem_rt == 0 {
                break;
            }
            let d = rem_rt.min(4) as u8;
            self.tile.build.labels.remove(&p);
            self.tile
                .build
                .cells
                .insert(p, repeater_delay(want_facing, d));
            rem_rt -= u32::from(d);
            added_repeaters += 1;
        }

        if let Some(ref net) = net_label {
            self.timing.add_equalization(net, added_repeaters, target_gt);
        }
        Ok(target_gt)
    }

    /// Drive a vertical target pin `target_pin = (tx, ty, tz)` from underneath via a compact
    /// 2-torch non-inverting vertical stack directly beneath `target_pin`:
    ///
    /// - `approach_pts` must approach along a cardinal axis toward `(tx, ty - 5, tz)` or
    ///   `(tx, ty - 6, tz)` (ending at least 2 blocks horizontally away from `(tx, tz)`, or 3
    ///   blocks away if at `ty - 6` so it can step up 1 block to `ty - 5`).
    /// - Places an inward repeater at `(tx + dx, ty - 5, tz + dz)`, a 2-torch stack at
    ///   `ty - 5..=ty - 1`, and dust (replacing an existing lever if present) at `target_pin`.
    pub fn feed_vertical_pin(
        &mut self,
        name: &str,
        approach_pts: &[Point],
        target_pin: Point,
    ) -> Result<NetTiming, HdlError> {
        let Some(&last_pt) = approach_pts.last() else {
            return Err(err(format!("feed_vertical_pin {name}: empty approach_pts")));
        };
        check_world(approach_pts)?;
        check_world(&[target_pin])?;
        let (tx, ty, tz) = target_pin;
        let ox = last_pt.0 - tx;
        let oz = last_pt.2 - tz;
        if (ox != 0 && oz != 0) || (ox == 0 && oz == 0) {
            return Err(err(format!(
                "feed_vertical_pin {name}: approach end {last_pt:?} must align on X or Z with {target_pin:?}"
            )));
        }
        let (dx, dz) = (ox.signum(), oz.signum());
        let dir_from_pin = Dir::from_delta(dx, dz).unwrap();
        let horiz_dist = ox.abs() + oz.abs();

        let mut pts = approach_pts.to_vec();
        if last_pt.1 == ty - 6 {
            if horiz_dist < 3 {
                return Err(err(format!(
                    "feed_vertical_pin {name}: approach at y-6 needs horiz_dist >= 3 (got {horiz_dist})"
                )));
            }
            pts.push((tx + 3 * dx, ty - 6, tz + 3 * dz));
            pts.push((tx + 2 * dx, ty - 5, tz + 2 * dz));
        } else if last_pt.1 == ty - 5 {
            if horiz_dist < 2 {
                return Err(err(format!(
                    "feed_vertical_pin {name}: approach at y-5 needs horiz_dist >= 2 (got {horiz_dist})"
                )));
            }
            pts.push((tx + 2 * dx, ty - 5, tz + 2 * dz));
        } else {
            return Err(err(format!(
                "feed_vertical_pin {name}: approach end Y ({}) must be target_pin.y - 5 ({}) or - 6 ({})",
                last_pt.1,
                ty - 5,
                ty - 6
            )));
        }
        pts.dedup();

        let mut txn = EditTxn::begin(self);
        let path_timing = txn.path_with_taps(name, &pts, true, false, DEFAULT_SPAN, &[], None)?;
        // Entry repeater driving the bottom solid block of the 2-torch stack.
        let rep_face = dir_from_pin.opposite().repeater_toward();
        txn.on_auto((tx + dx, ty - 5, tz + dz), &repeater(rep_face))?;
        txn.put((tx, ty - 5, tz), SOLID)?;
        txn.put((tx, ty - 4, tz), "minecraft:redstone_torch[lit=true]")?;
        txn.put((tx, ty - 3, tz), SOLID)?;
        txn.put((tx, ty - 2, tz), "minecraft:redstone_torch[lit=false]")?;
        // The pin may already have a support, which the stack replaces.
        let top = (tx, ty - 1, tz);
        if let Some(prev) = txn.router.tile.build.cells.get(&top) {
            if ["redstone", "repeater", "comparator", "lever", "observer", "piston"]
                .iter()
                .any(|part| prev.contains(part))
            {
                return Err(err(format!("collision at {top:?}: {prev} vs {SOLID}")));
            }
        }
        txn.set_cell(top, SOLID.to_owned());

        if txn
            .router
            .tile
            .build
            .cells
            .get(&target_pin)
            .is_some_and(|s| s.starts_with("minecraft:lever"))
        {
            txn.replace(target_pin, DUST)?;
        } else {
            txn.put(target_pin, DUST)?;
        }
        txn.set_label(target_pin, name.to_owned());

        let total_reps = path_timing.repeaters + 1;
        let torches = 2;
        let total = NetTiming::new(
            name,
            total_reps,
            torches,
            path_timing.length + 6,
            (total_reps as u32) * 2 + (torches as u32) * 2,
        );
        txn.record_timing(total.clone());
        txn.commit();
        Ok(total)
    }

    /// Build a 2×1 alternating glowstone/glass upward riser and record its timing in [`Self::timing`].
    #[allow(clippy::too_many_arguments)]
    pub fn glow_riser_up(
        &mut self,
        label: &str,
        x: i32,
        z: i32,
        y_lo: i32,
        y_hi: i32,
        entry_from: Dir,
        exit_to: Dir,
    ) -> Result<TowerEndpoints, HdlError> {
        let ep = glow_riser_up(&mut self.tile, label, x, z, y_lo, y_hi, entry_from, exit_to)?;
        self.timing.record(NetTiming::new(
            label,
            ep.repeaters,
            0,
            (y_hi - y_lo).unsigned_abs() as usize,
            ep.delay_gt,
        ));
        Ok(ep)
    }

    /// Build a 3×2 glass+dust upward spiral tower and record its timing in [`Self::timing`].
    #[allow(clippy::too_many_arguments)]
    pub fn glass_tower_up(
        &mut self,
        label: &str,
        x: i32,
        z: i32,
        y_lo: i32,
        y_hi: i32,
        entry_from: Dir,
        exit_to: Dir,
    ) -> Result<TowerEndpoints, HdlError> {
        let ep = glass_tower_up(&mut self.tile, label, x, z, y_lo, y_hi, entry_from, exit_to)?;
        self.timing.record(NetTiming::new(
            label,
            ep.repeaters,
            0,
            (y_hi - y_lo).unsigned_abs() as usize,
            ep.delay_gt,
        ));
        Ok(ep)
    }

    /// Build a 3×3 hollow solid downward spiral drop and record its timing in [`Self::timing`].
    #[allow(clippy::too_many_arguments)]
    pub fn spiral_drop_down(
        &mut self,
        label: &str,
        x: i32,
        z: i32,
        y_hi: i32,
        y_lo: i32,
        entry_from: Dir,
        exit_to: Dir,
    ) -> Result<TowerEndpoints, HdlError> {
        let ep =
            spiral_drop_down(&mut self.tile, label, x, z, y_hi, y_lo, entry_from, exit_to)?;
        self.timing.record(NetTiming::new(
            label,
            ep.repeaters,
            0,
            (y_hi - y_lo).unsigned_abs() as usize,
            ep.delay_gt,
        ));
        Ok(ep)
    }

    /// Run physical crosstalk DRC across the entire board tile.
    pub fn check_crosstalk(&self) -> Vec<CrosstalkIssue> {
        check_crosstalk(&self.tile)
    }

    /// Format a 3D floorplan report for the board tile and all placed regions.
    pub fn floorplan_report(&self) -> String {
        self.planner.report(&self.tile)
    }
}

/// Expand a vertical climb or drop of `dy` blocks along cardinal axis `(dx, dz)` into
/// `<= 12`-step 1:1 ramps separated by 3-block flat repeater landings. Appends waypoints to `out`
/// and returns the final point.
pub fn push_stair(out: &mut Vec<Point>, start: Point, dy: i32, dx: i32, dz: i32) -> Point {
    let mut cur = start;
    let mut rem = dy.abs();
    let sgn = dy.signum();
    while rem > 0 {
        let step = rem.min(12);
        cur = (cur.0 + dx * step, cur.1 + sgn * step, cur.2 + dz * step);
        out.push(cur);
        rem -= step;
        if rem > 0 {
            cur = (cur.0 + dx * 3, cur.1, cur.2 + dz * 3);
            out.push(cur);
        }
    }
    cur
}
