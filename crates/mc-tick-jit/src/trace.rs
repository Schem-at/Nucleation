//! Recover the circuit using mc-tick's own directional power queries.
use super::*;
use mc_tick::behaviour::ComparatorOutputs;
use mc_tick::{
    Descriptor, Dir, PowerSource, StateId, StateRegistry, VanillaRules, World, ALL_DIRS,
};
use std::collections::VecDeque;
use Dir::*;

#[derive(Clone, Copy, Debug)]
enum Kind {
    Passive,
    Wire,
    Lever,
    Torch(Dir),
    Repeater(Dir),
    Comparator(Dir, bool),
    Lamp,
    Bin(u8),
    Block,
}
use Kind::*;

#[derive(Clone, Copy)]
struct Part {
    kind: Kind,
    off: StateId,
    on: StateId,
}
fn classify(id: StateId, reg: &mut StateRegistry) -> Result<Part, String> {
    let desc = Descriptor::parse(reg.descriptor(id).ok_or("unknown state")?);
    let face = || {
        desc.facing()
            .filter(|d| matches!(d, North | South | East | West))
            .ok_or("expected horizontal facing")
    };
    let name = desc.name.strip_prefix("minecraft:").unwrap_or(&desc.name);
    let (kind, prop) = match name {
        "redstone_wire" => (Wire, "power"),
        "lever" => (Lever, "powered"),
        "redstone_torch" => (Torch(Down), "lit"),
        "redstone_wall_torch" => (Torch(face()?.opposite()), "lit"),
        "repeater" => (Repeater(face()?), "powered"),
        "comparator" => (
            Comparator(face()?, desc.get("mode") == Some("subtract")),
            "powered",
        ),
        "redstone_lamp" => (Lamp, ""),
        "redstone_block" => (Block, ""),
        "composter" => (
            Bin(desc
                .get("level")
                .unwrap_or("0")
                .parse::<u8>()
                .ok()
                .filter(|x| *x <= 8)
                .ok_or("invalid composter")?),
            "",
        ),
        "air" | "glass" | "stone" | "smooth_stone" | "sea_lantern" | "glowstone"
        | "polished_deepslate" | "quartz_block" | "iron_block" | "gold_block" | "cobblestone" => {
            (Passive, "")
        }
        n if n.ends_with("_concrete") || n.ends_with("_wool") || n.ends_with("_stained_glass") => {
            (Passive, "")
        }
        other => return Err(format!("unsupported component {other}")),
    };
    let (low, high) = if prop == "power" {
        ("0", "15")
    } else {
        ("false", "true")
    };
    let mut intern = |v| {
        if prop.is_empty() {
            Ok(id)
        } else {
            reg.intern(&desc.with(prop, v)).map_err(|e| e.to_string())
        }
    };
    Ok(Part {
        kind,
        off: intern(low)?,
        on: intern(high)?,
    })
}

#[derive(Default, Clone)]
struct Terms {
    floor: u8,
    edges: Vec<(Pos, u8)>,
}
impl Terms {
    fn value(&self, indices: &FxHashMap<Pos, Id>, ir: &mut Builder) -> Id {
        let mut result = self.floor as Id;
        for &(p, loss) in &self.edges {
            let term = ir.emit(Sub(indices[&p], loss.into()));
            result = ir.emit(Max(result, term));
        }
        result
    }
}
struct Node {
    kind: Kind,
    main: Terms,
    side: Terms,
    digital_sub: Vec<(Terms, Terms)>,
}
impl Node {
    fn deps(&self) -> impl Iterator<Item = Pos> + '_ {
        self.main
            .edges
            .iter()
            .chain(&self.side.edges)
            .chain(
                self.digital_sub
                    .iter()
                    .flat_map(|(a, b)| a.edges.iter().chain(&b.edges)),
            )
            .map(|e| e.0)
    }
    fn lower(&self, idx: &FxHashMap<Pos, Id>, ir: &mut Builder) -> Id {
        let mut a = self.main.value(idx, ir);
        for (rear, side) in &self.digital_sub {
            let x = rear.value(idx, ir);
            let y = side.value(idx, ir);
            let term = ir.emit(Sub(x, y));
            a = ir.emit(Max(a, term));
        }
        let b = self.side.value(idx, ir);
        match self.kind {
            Torch(_) => ir.emit(Not(a)),
            Repeater(_) | Lamp => ir.emit(Bool(a)),
            Comparator(_, true) => ir.emit(Sub(a, b)),
            Comparator(_, false) => ir.emit(Compare(a, b)),
            _ => a,
        }
    }
}

struct Trace {
    world: World,
    parts: Vec<Option<Part>>,
    rules: VanillaRules,
    outputs: ComparatorOutputs,
    feeds: FxHashMap<Pos, Terms>,
    paths: FxHashMap<Pos, Terms>,
    dust_visited: FxHashSet<Pos>,
    dust_q: VecDeque<(Pos, u8)>,
    dust_budget: usize,
}
fn sides(d: Dir) -> [Dir; 2] {
    if d == North || d == South {
        [West, East]
    } else {
        [North, South]
    }
}
const FLAT: [Dir; 4] = [North, South, West, East];
impl Trace {
    fn part(&self, p: Pos) -> Part {
        self.parts[self.world.get(p).raw() as usize].unwrap()
    }
    fn kind(&self, p: Pos) -> Kind {
        self.part(p).kind
    }
    fn solid(&self, p: Pos) -> bool {
        self.rules.is_conductor(&self.world, p)
    }
    fn power(&self, p: Pos, dir: Dir, side: bool) -> u8 {
        if side {
            self.rules
                .control_input_signal(&self.world, &self.outputs, p, dir)
        } else {
            self.rules
                .signal_strength(&self.world, &self.outputs, p, dir)
        }
    }
    // With fixed topology, each incoming signal is the max of direct sources.
    // Probe one source at a time on a private all-off world. This retains the
    // actual engine's wire arms, conductor rules and diode direction semantics.
    fn sense(&mut self, p: Pos, toward: Dir, side: bool, wires: bool, terms: &mut Terms) {
        terms.floor = terms.floor.max(self.power(p, toward, side));
        if terms.floor == 15 {
            terms.edges.clear();
            return;
        }
        let through = !side && self.solid(p);
        let probe_one = |tr: &mut Self, s: Pos, part: Part, terms: &mut Terms| {
            let cmp = matches!(part.kind, Comparator(..));
            tr.world.set(s, part.on);
            if cmp {
                tr.outputs.insert(s, 15);
            }
            let val = tr.power(p, toward, side);
            tr.world.set(s, part.off);
            if cmp {
                tr.outputs.remove(&s);
            }
            if val == 15 {
                terms.edges.push((s, 0))
            }
        };
        let p_part = self.part(p);
        let direct_possible = match p_part.kind {
            Lever => true,
            Torch(att) => att != toward,
            Repeater(f) | Comparator(f, _) => f.opposite() == toward,
            Wire if wires => true,
            _ => false,
        };
        if direct_possible {
            probe_one(self, p, p_part, terms);
        }
        if through {
            for d in ALL_DIRS {
                let s = p.offset(d);
                let part = self.part(s);
                let strong_possible = match part.kind {
                    Lever => true,
                    Torch(_) => d == Down,
                    Repeater(f) | Comparator(f, _) => f == d,
                    Wire if wires => true,
                    _ => false,
                };
                if strong_possible {
                    probe_one(self, s, part, terms);
                }
            }
        }
    }
    fn source(&mut self, p: Pos) -> Terms {
        if let Some(t) = self.feeds.get(&p) {
            return t.clone();
        }
        let mut t = Terms::default();
        for d in ALL_DIRS {
            self.sense(p.offset(d), d.opposite(), false, false, &mut t);
        }
        self.feeds.insert(p, t.clone());
        t
    }
    // Every dust step loses one. An incoming edge further than 14 steps
    // contributes zero. Search *backwards* because glass rises are one-way.
    fn dust(&mut self, p: Pos) -> Result<Terms, String> {
        if let Some(t) = self.paths.get(&p) {
            return Ok(t.clone());
        }
        let mut result = Terms::default();
        self.dust_visited.clear();
        self.dust_visited.insert(p);
        self.dust_q.clear();
        self.dust_q.push_back((p, 0u8));
        while let Some((v, d)) = self.dust_q.pop_front() {
            // A large connected sheet can make many overlapping searches.
            self.dust_budget = self
                .dust_budget
                .checked_sub(1)
                .ok_or("dust tracing budget exceeded")?;
            let t = self.source(v);
            result.floor = result.floor.max(t.floor.saturating_sub(d));
            result
                .edges
                .extend(t.edges.into_iter().map(|(s, _)| (s, d)));
            if d == 14 {
                continue;
            }
            let covered = self.solid(v.offset(Up));
            for dir in FLAT {
                let n = v.offset(dir);
                let stair = if !self.solid(n) {
                    Some(n.offset(Down))
                } else if !covered {
                    Some(n.offset(Up))
                } else {
                    None
                };
                for a in std::iter::once(n).chain(stair) {
                    if matches!(self.kind(a), Wire) && self.dust_visited.insert(a) {
                        self.dust_q.push_back((a, d + 1))
                    }
                }
            }
        }
        result.edges.sort_unstable();
        result.edges.dedup_by_key(|e| e.0);
        result.edges.retain(|e| 15 - e.1 > result.floor);
        self.paths.insert(p, result.clone());
        Ok(result)
    }
    fn locks(&self, p: Pos, d: Dir) -> impl Iterator<Item = Pos> + '_ {
        sides(d).into_iter().filter_map(move |s| {
            let port = p.offset(s);
            matches!(self.kind(port),Repeater(f)|Comparator(f,_) if f==s).then_some(port)
        })
    }
    // At a stable point s = max(0, rear - max(external, s - k)).
    // For k > 0, s > 0 iff rear > external. Only substitute at a
    // lossless Boolean tap, never for analog probes or delayed feedback.
    fn digital_feedback(&mut self, src: Pos) -> Result<Option<(Terms, Terms)>, String> {
        let n = self.node(src, false)?;
        let mut ext = Terms {
            floor: n.side.floor,
            ..Default::default()
        };
        let mut feedback = false;
        for (q, _) in n.side.edges {
            if matches!(self.kind(q), Wire) {
                let path = self.dust(q)?;
                ext.floor = ext.floor.max(path.floor);
                for (v, k) in path.edges {
                    if v == src && k > 0 {
                        feedback = true
                    } else {
                        ext.edges.push((v, k))
                    }
                }
            } else {
                ext.edges.push((q, 0))
            }
        }
        Ok(feedback.then_some((n.main, ext)))
    }
    fn node(&mut self, p: Pos, clocked: bool) -> Result<Node, String> {
        let kind = self.kind(p);
        let mut main = Terms::default();
        let mut side = Terms::default();
        let mut digital_sub = Vec::new();
        match kind {
            Lamp => {
                for d in ALL_DIRS {
                    self.sense(p.offset(d), d.opposite(), false, true, &mut main)
                }
            }
            Repeater(d) => {
                if !clocked && self.locks(p, d).next().is_some() {
                    return Err(format!("potential repeater lock at {p:?}"));
                }
                let tap = p.offset(d);
                self.sense(tap, d.opposite(), false, true, &mut main);
                if matches!(self.kind(tap), Wire) && main.edges.as_slice() == [(tap, 0)] {
                    let mut terms = self.dust(tap)?;
                    let mut replaced = Vec::new();
                    for &(src, loss) in &terms.edges {
                        if loss == 0 && matches!(self.kind(src), Comparator(_, true)) {
                            if let Some(pair) = self.digital_feedback(src)? {
                                digital_sub.push(pair);
                                replaced.push(src);
                            }
                        }
                    }
                    if !replaced.is_empty() {
                        terms.edges.retain(|(s, _)| !replaced.contains(s));
                        main = terms;
                    }
                }
            }
            Torch(d) => self.sense(p.offset(d), d.opposite(), false, true, &mut main),
            Comparator(d, _) => {
                let rear = p.offset(d);
                if let Bin(v) = self.kind(rear) {
                    main.floor = v
                } else {
                    if self.solid(rear) && matches!(self.kind(rear.offset(d)), Bin(_)) {
                        return Err(format!("through-block analog override at {p:?}"));
                    }
                    self.sense(rear, d.opposite(), false, true, &mut main);
                }
                for s in sides(d) {
                    self.sense(p.offset(s), s.opposite(), true, true, &mut side)
                }
            }
            Wire => main = self.dust(p)?,
            Block => main.floor = 15,
            _ => return Err(format!("unsupported probe {kind:?} at {p:?}")),
        }
        Ok(Node {
            kind,
            main,
            side,
            digital_sub,
        })
    }
}

pub(super) fn compile(
    snapshot: Snapshot,
    inputs: &[Pos],
    probes: &[Pos],
) -> Result<Circuit, String> {
    let mut tr = prepare(snapshot, inputs, probes)?;
    lower(&mut tr, inputs, probes, None)
}

fn prepare(snapshot: Snapshot, inputs: &[Pos], probes: &[Pos]) -> Result<Trace, String> {
    let mut reg = snapshot.registry;
    let mut parts = vec![None; reg.len()];
    let mut world = snapshot.world;
    let b = world.bounds();
    if [b.min.x, b.min.y, b.min.z, b.max.x, b.max.y, b.max.z]
        .iter()
        .any(|n| !(i32::MIN + 4..=i32::MAX - 4).contains(n))
    {
        return Err("insufficient coordinate margin for neighbor queries".into());
    }
    if probes.is_empty() || inputs.iter().chain(probes).any(|p| !world.contains(*p)) {
        return Err("expected in-bounds pins and at least one probe".into());
    }
    let mut idx = FxHashMap::with_capacity_and_hasher(inputs.len(), FxBuildHasher);
    for (j, &p) in inputs.iter().enumerate() {
        if idx.insert(p, j + 16).is_some() {
            return Err("duplicate lever input".into());
        }
    }
    let mut count = 0;
    let air = classify(StateId::AIR, &mut reg)?;
    parts[0] = Some(air);
    let bounds = world.bounds();
    let states_len = world.raw_states().len();
    for cell_idx in 0..states_len {
        let id = world.raw_states()[cell_idx];
        if id == StateId::AIR {
            continue;
        }
        let i = id.raw() as usize;
        if parts[i].is_none() {
            parts[i] = Some(classify(id, &mut reg)?)
        }
        let part = parts[i].unwrap();
        if matches!(part.kind, Lever) {
            let p = bounds.position_of(cell_idx).unwrap();
            if !idx.contains_key(&p) {
                return Err(format!("undeclared lever at {p:?}"));
            }
            count += 1;
        }
        if id != part.off {
            let p = bounds.position_of(cell_idx).unwrap();
            world.set(p, part.off);
        }
    }
    if count != inputs.len() {
        return Err("input pin is not a lever".into());
    }
    let mut lookup = vec![None; reg.len()];
    for part in parts.into_iter().flatten() {
        lookup[part.off.raw() as usize] = Some(part)
    }
    let rules = mc_tick::register_all(&mut reg, &mut Default::default());
    Ok(Trace {
        world,
        parts: lookup,
        rules,
        outputs: Default::default(),
        feeds: FxHashMap::with_hasher(FxBuildHasher),
        paths: FxHashMap::with_hasher(FxBuildHasher),
        dust_visited: FxHashSet::with_hasher(FxBuildHasher),
        dust_q: VecDeque::new(),
        dust_budget: 5_000_000,
    })
}

fn lower(
    tr: &mut Trace,
    inputs: &[Pos],
    probes: &[Pos],
    clock: Option<(Pos, bool)>,
) -> Result<Circuit, String> {
    let mut idx: FxHashMap<Pos, Id> = FxHashMap::with_capacity_and_hasher(inputs.len() + 64, FxBuildHasher);
    for (i, &p) in inputs.iter().enumerate() {
        idx.insert(p, i + 16);
    }
    if let Some((p, high)) = clock {
        idx.insert(p, usize::from(high) * 15);
    }
    let mut ir = Builder {
        inputs: inputs.len(),
        ..Default::default()
    };
    let mut pending: FxHashMap<Pos, Node> = FxHashMap::with_hasher(FxBuildHasher);
    let mut work = Vec::new();
    // Explicit stack, so a long comparator path cannot overflow the host stack.
    for &root in probes {
        work.push((root, false));
        while let Some((p, finish)) = work.pop() {
            if idx.contains_key(&p) {
                continue;
            }
            if finish {
                let node: Node = pending.remove(&p).unwrap();
                idx.insert(p, node.lower(&idx, &mut ir));
                if ir.ops.len() > 500_000 {
                    return Err("settled program exceeds operation budget".into());
                }
            } else {
                if pending.contains_key(&p) {
                    return Err(format!("feedback at {p:?}"));
                }
                let node = tr.node(p, clock.is_some())?;
                work.push((p, true));
                work.extend(node.deps().map(|q| (q, false)));
                pending.insert(p, node);
            }
        }
    }
    let mut data: Vec<u8> = (0..16).collect();
    data.resize(16 + inputs.len() + ir.ops.len(), 0);
    let mut circuit = Circuit {
        inputs: inputs.len(),
        ops: ir.ops,
        outputs: probes.iter().map(|p| idx[p]).collect(),
        data,
    };
    circuit.compact_dce();
    Ok(circuit)
}

pub(super) fn clocked_plan(
    snapshot: Snapshot,
    inputs: &[Pos],
    clock: Pos,
    probes: &[Pos],
) -> Result<ClockedPlan, String> {
    let mut pins = inputs.to_vec();
    pins.push(clock);
    let mut powered = FxHashSet::with_hasher(FxBuildHasher);
    for (p, id) in snapshot.world.iter_non_air() {
        if snapshot
            .registry
            .descriptor(id)
            .is_some_and(|d| d.contains("powered=true"))
        {
            powered.insert(p);
        }
    }
    if powered.contains(&clock) {
        return Err("start with the clock low".into());
    }
    let mut tr = prepare(snapshot, &pins, probes)?;
    let mut state = Vec::new();
    let mut controls = Vec::new();
    let mut ranges = Vec::new();
    for (p, _) in tr.world.iter_non_air() {
        let Repeater(d) = tr.kind(p) else { continue };
        let start = controls.len();
        controls.extend(tr.locks(p, d));
        if controls.len() != start {
            state.push(p);
            ranges.push(start..controls.len());
        }
    }
    if state.is_empty() {
        return Err("no side-locked repeaters found".into());
    }
    // Verify the lock signals depend only on the clock. A secondary data
    // lever, a loop or a latch on a lock path causes lowering to fail.
    let mut locks = lower(&mut tr, &[clock], &controls, None)
        .map_err(|e| format!("lock control must be independent of state and data: {e}"))?;
    let mut outputs = probes.to_vec();
    outputs.extend_from_slice(&state);
    let mut phase = |high| -> Result<ClockedPhasePlan, String> {
        let mut levels = vec![0; controls.len()];
        locks.evaluate(&[high], &mut levels).map_err(String::from)?;
        let mut sources = inputs.to_vec();
        let mut held = vec![];
        for (i, r) in ranges.iter().enumerate() {
            if levels[r.clone()].iter().any(|&x| x != 0) {
                held.push(i);
                sources.push(state[i]);
            }
        }
        // Only locked repeaters are cut. Open repeaters are real gates,
        // and any remaining combinational cycle is rejected by lower().
        let circuit = lower(&mut tr, &sources, &outputs, Some((clock, high)))?;
        Ok(ClockedPhasePlan { circuit, held })
    };
    let low = phase(false)?;
    let high = phase(true)?;
    let initial = state.iter().map(|p| powered.contains(p)).collect();
    Ok(ClockedPlan {
        low,
        high,
        initial,
        inputs: inputs.len(),
        probes: probes.len(),
    })
}
