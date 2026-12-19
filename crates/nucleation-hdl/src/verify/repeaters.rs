//! Simulation-backed placement rule for the last cell before a torch.
//! Dust can weakly power the support when the incoming signal has strength to spare.
use super::{prop, simulate, Levers, Sim};
use crate::{hardware::Point, pla::Build, routing::is_solid_opaque};
use std::collections::BTreeSet;

const SETTLE: u64 = 256;
const NS: &str = "minecraft:redstone_wire[east=none,north=side,power=0,south=side,west=none]";
const EW: &str = "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]";

/// A terminal repeater with measured input strength.
#[derive(Debug)]
pub struct TorchFeed {
    /// Repeater coordinates.
    pub pos: Point,
    /// Lowest nonzero power observed on the preceding dust.
    pub minimum: Option<i32>,
    /// Directional dust if the joint substitution passed replay.
    pub replacement: Option<&'static str>,
    rear: Point,
    axis: &'static str,
    saw_off: bool,
}

fn candidate(build: &Build, pos: Point, state: &str) -> Option<TorchFeed> {
    if !state.starts_with("minecraft:repeater[")
        || prop(state, "delay") != Some("1")
        || prop(state, "locked") != Some("false")
    {
        return None;
    }
    let (dx, dz, axis) = match prop(state, "facing")? {
        "west" => (1, 0, EW),
        "east" => (-1, 0, EW),
        "north" => (0, 1, NS),
        "south" => (0, -1, NS),
        _ => return None,
    };
    let at = |p| build.cells.get(&p).map(String::as_str).unwrap_or("");
    let (x, y, z) = pos;
    let rear = (x - dx, y, z - dz);
    let (a, c) = (x + dx, z + dz);
    if !at(rear).starts_with("minecraft:redstone_wire") || !is_solid_opaque(at((a, y, c))) {
        return None;
    }
    // Avoid lateral junctions, including stair steps and locking inputs.
    for s in [-1, 1] {
        for h in -1..=1 {
            let side = at((x + s * dz, y + h, z + s * dx));
            if side.starts_with("minecraft:redstone_wire")
                || (h == 0
                    && !side.is_empty()
                    && !is_solid_opaque(side)
                    && side != "minecraft:glass")
            {
                return None;
            }
        }
    }
    let mut torch = at((a, y + 1, c)).starts_with("minecraft:redstone_torch[");
    for (i, k, f) in [
        (1, 0, "east"),
        (-1, 0, "west"),
        (0, 1, "south"),
        (0, -1, "north"),
    ] {
        let side = at((a + i, y, c + k));
        torch |=
            side.starts_with("minecraft:redstone_wall_torch[") && prop(side, "facing") == Some(f);
    }
    torch.then_some(TorchFeed {
        pos,
        minimum: None,
        replacement: None,
        rear,
        axis,
        saw_off: false,
    })
}

fn start(build: &Build) -> Result<Sim, String> {
    let mut sim = simulate(build, SETTLE)?;
    sim.sim.discard_recording();
    if !sim.sim.is_quiescent() || sim.sim.refusal().is_some() {
        return Err("expected a supported, settling combinational circuit".into());
    }
    Ok(sim)
}
fn sweep(
    build: &Build,
    inputs: &[Point],
    mut sample: impl FnMut(&Sim, &[bool]) -> Result<(), String>,
) -> Result<(), String> {
    let mut sim = start(build)?;
    let mut levers = Levers::new(&sim, inputs.to_vec());
    for i in 0..1usize << inputs.len() {
        let gray = i ^ (i >> 1);
        let bits: Vec<_> = (0..inputs.len()).map(|k| gray & (1 << k) != 0).collect();
        if !levers.set(&mut sim, &bits, SETTLE)
            || sim.sim.refusal().is_some()
            || inputs
                .iter()
                .zip(&bits)
                .any(|(&(x, y, z), &b)| sim.powered(x, y, z) != Some(b))
        {
            return Err(format!(
                "input {gray}: lever drive failed or circuit did not settle"
            ));
        }
        sample(&sim, &bits)?;
    }
    Ok(())
}

/// Sweep all levers in Gray-code order on a small combinational fixture.
/// Compare every other cell's settled state, including dust power, before
/// suggesting a batch. Exclude timing-sensitive cells via the keep set.
/// No changes are made to the supplied build.
pub fn audit_torch_feeds(build: &Build, keep: &BTreeSet<Point>) -> Result<Vec<TorchFeed>, String> {
    let inputs: Vec<_> = build
        .cells
        .iter()
        .filter_map(|(&p, s)| s.starts_with("minecraft:lever[").then_some(p))
        .collect();
    if !(1..=10).contains(&inputs.len()) {
        return Err("expected 1..10 test levers on a combinational board".into());
    }
    let (lo, hi) = build.bounds();
    let extent = |a: i32, b: i32| i64::from(b) - i64::from(a) + 9;
    if [lo.0, lo.1, lo.2, hi.0, hi.1, hi.2]
        .iter()
        .any(|v| v.unsigned_abs() > 1_000_000_000)
        || extent(lo.0, hi.0)
            .saturating_mul(extent(lo.1, hi.1))
            .saturating_mul(extent(lo.2, hi.2))
            > 2_000_000
        || build.cells.len() > 4_000_000 >> inputs.len()
    {
        return Err("audit a smaller isolated circuit".into());
    }
    let mut feeds: Vec<_> = build
        .cells
        .iter()
        .filter(|(p, _)| !keep.contains(*p))
        .filter_map(|(&p, s)| candidate(build, p, s))
        .collect();
    if feeds.is_empty() {
        return Ok(feeds);
    }
    sweep(build, &inputs, |sim, _| {
        for f in &mut feeds {
            let (x, y, z) = f.rear;
            let power = sim.power(x, y, z);
            let (x, y, z) = f.pos;
            if power < 0
                || sim.powered(x, y, z) != Some(power > 0)
                || prop(sim.block(x, y, z), "locked") != Some("false")
            {
                return Err(format!("unexpected drive or lock at {:?}", f.pos));
            }
            if power == 0 {
                f.saw_off = true;
            } else {
                f.minimum = Some(f.minimum.unwrap_or(15).min(power));
            }
        }
        Ok(())
    })?;
    let mut trial = build.clone();
    let mut changed = BTreeSet::new();
    for f in &mut feeds {
        if f.saw_off && f.minimum.is_some_and(|v| v >= 2) {
            trial.cells.insert(f.pos, f.axis.into());
            f.replacement = Some(f.axis);
            changed.insert(f.pos);
        }
    }
    if changed.is_empty() {
        return Ok(feeds);
    }
    let mut reference = start(build)?;
    let mut levers = Levers::new(&reference, inputs.clone());
    let unchanged: Vec<_> = build
        .cells
        .keys()
        .filter(|p| !changed.contains(*p))
        .copied()
        .collect();
    sweep(&trial, &inputs, |sim, bits| {
        if !levers.set(&mut reference, bits, SETTLE) {
            return Err("reference did not settle".into());
        }
        for &(x, y, z) in &unchanged {
            if reference.block(x, y, z) != sim.block(x, y, z) {
                return Err(format!("joint substitution changed ({x},{y},{z}) for {bits:?}; keep the original repeaters"));
            }
        }
        Ok(())
    })?;
    Ok(feeds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pla::{repeater, LEVER_OFF, TORCH};

    fn fixture(length: i32) -> Build {
        let mut b = Build::default();
        for x in 0..=length + 2 {
            b.cells.insert((x, 0, 0), "minecraft:stone".into());
        }
        b.cells.insert((0, 1, 0), LEVER_OFF.into());
        for x in 1..=length {
            b.cells.insert((x, 1, 0), EW.into());
        }
        b.cells.insert((length + 1, 1, 0), repeater("west"));
        b.cells.insert((length + 2, 1, 0), "minecraft:stone".into());
        b.cells.insert((length + 2, 2, 0), TORCH.into());
        b
    }

    #[test]
    fn weak_power_threshold_and_no_mutation() {
        for (length, minimum, replacement) in [
            (14, Some(2), Some(EW)),
            (15, Some(1), None),
            (16, None, None),
        ] {
            let b = fixture(length);
            let result = audit_torch_feeds(&b, &BTreeSet::new()).unwrap();
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].minimum, minimum);
            assert_eq!(result[0].replacement, replacement);
            assert_eq!(b.cells[&result[0].pos], repeater("west"));
        }
    }

    #[test]
    fn protects_delay_lock_branch_and_keep_list() {
        let mut b = fixture(2);
        let p = (3, 1, 0);
        assert!(audit_torch_feeds(&b, &BTreeSet::from([p]))
            .unwrap()
            .is_empty());
        for state in [
            repeater("west").replace("delay=1", "delay=3"),
            repeater("west").replace("locked=false", "locked=true"),
        ] {
            assert!(candidate(&b, p, &state).is_none());
        }
        b.cells.insert((3, 2, 1), NS.into());
        assert!(audit_torch_feeds(&b, &BTreeSet::new()).unwrap().is_empty());
    }

    #[test]
    fn replay_rejects_a_shared_strong_power_load() {
        let mut b = fixture(2);
        b.cells.insert((5, 0, 0), "minecraft:stone".into());
        b.cells.insert((5, 1, 0), EW.into());
        let err = audit_torch_feeds(&b, &BTreeSet::new()).unwrap_err();
        assert!(err.contains("joint substitution changed"), "{err}");
    }
}
