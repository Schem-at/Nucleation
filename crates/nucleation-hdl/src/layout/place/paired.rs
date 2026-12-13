//! A four-way selector for primary data inputs. Keep first-stage
//! probes in the build, and expose both control contacts to the router.
use super::*;

// A single-output selector can only absorb both children if they have
// no other consumers. In particular keep all externally requested cuts
// and all explicitly assigned lane words. The inferred partition takes
// its members from indexed names, so preserve those too.
pub(super) struct Pair<'a> {
    pub halves: [&'a String; 2],
    pub ports: [&'a String; 7],
}
pub(super) fn paired_selectors<'a>(
    nodes: &'a [(String, Node)],
    primary: &[String],
    outputs: &[String],
    regs: &[crate::blif::Latch],
    lanes: &crate::LaneLayout,
) -> HashMap<&'a str, Pair<'a>> {
    let mut uses = HashMap::<&str, usize>::new();
    for n in outputs
        .iter()
        .chain(regs.iter().map(|l| &l.input))
        .chain(lanes.buses.iter().flatten())
        .chain(lanes.regions.iter().flatten().flatten())
        .chain(nodes.iter().flat_map(|(_, v)| &v.0))
    {
        *uses.entry(n).or_default() += 1;
    }
    let inputs: HashSet<_> = primary.iter().collect();
    let mut halves = HashMap::<&str, [&String; 3]>::new();
    let mut pairs = HashMap::new();
    for (n, (args, tt, _)) in nodes {
        let Some(order) = selector_ports(tt) else {
            continue;
        };
        let [lo, sel, hi] = order.map(|i| &args[i]);
        if let (Some(&l), Some(&h)) = (halves.get(lo.as_str()), halves.get(hi.as_str())) {
            if l[1] == h[1] {
                pairs.insert(
                    n.as_str(),
                    Pair {
                        halves: [hi, lo],
                        ports: [h[0], h[1], h[2], l[0], l[1], l[2], sel],
                    },
                );
            }
        }
        // Packing primary data inputs keeps the dense register bank
        // clear for interconnect. Both address pins remain unrestricted.
        if inputs.contains(lo)
            && inputs.contains(hi)
            && !n.ends_with(']')
            && uses.get(n.as_str()) == Some(&1)
        {
            halves.insert(n, [lo, sel, hi]);
        }
    }
    pairs
}

// Two mirrored first-level selectors occupy the same span on two planes.
// Second-level controls suppress one comparator in each plane. A short
// isolated descent combines their results at the output contact.
pub(super) fn selector4(
    vid: String,
    ins: Vec<String>,
    halves: [String; 2],
) -> Result<Cell, HdlError> {
    let mut b = Build::default();
    for y in [0, 2] {
        let mut r = selector_inputs()?;
        // A dust connection here turns the intermediate wire away
        // from the shared control block, preventing feedback.
        row(&mut r, 0, 2, DUST)?;
        row(&mut r, 0, 3, DUST)?;
        put(&mut r, (0, 1, 4), "minecraft:red_concrete")?;
        row(
            &mut r,
            1,
            3,
            "minecraft:comparator[facing=west,mode=subtract,powered=false]",
        )?;
        row(&mut r, 1, 4, &repeater("south"))?;
        put(&mut r, (2, 1, 3), "minecraft:red_concrete")?;
        for (p, s) in r.cells {
            put(&mut b, offset(p, (0, y, 0)), &s)?;
        }
    }
    row(&mut b, 2, 6, DUST)?;
    put(&mut b, (1, 1, 6), "minecraft:red_concrete")?;
    put(
        &mut b,
        (1, 1, 5),
        "minecraft:redstone_wall_torch[facing=north,lit=true]",
    )?;
    put(&mut b, (1, 2, 5), "minecraft:red_concrete")?;
    put(&mut b, (1, 3, 5), "minecraft:redstone_torch[lit=true]")?;
    for (x, y, z) in [(2, 3, 2), (3, 2, 2)] {
        put(&mut b, (x, y - 1, z), "minecraft:gray_concrete")?;
        put(&mut b, (x, y, z), DUST)?;
    }
    Ok(Cell {
        vid,
        ins,
        b,
        pitch: 1,
        halves: Some(halves),
        gate_gt: 8,
        strength: 12,
        output: (1, 0, 1),
        span: (2, 1, 2),
    })
}

#[cfg(all(test, feature = "mc-tick"))]
mod tests {
    use super::*;
    use crate::verify::simulate;
    #[test]
    fn stacked_pairs_settle_after_each_input_transition() {
        let cell = selector4("mux4".into(), vec![], ["hi".into(), "lo".into()]).unwrap();
        let mut worst = [0; 7];
        for level in [2, 15] {
            let start = -3 - (15 - level);
            let end = -start;
            for orientation in 0..8 {
                let f = cell.frame((0, 0, 0), orientation);
                let mut b = Build::default();
                let mut levers = Vec::new();
                for base in [0, 4] {
                    for (&p, s) in &cell.b.cells {
                        put(&mut b, offset(p, (0, base, 0)), s).unwrap();
                    }
                    for j in 0..7 {
                        let (y, z) = (
                            base + 1 + if (3..6).contains(&j) { 2 } else { 0 },
                            if j == 6 { 6 } else { 3 * (j % 3) },
                        );
                        let sign = if j == 6 { 1 } else { -1 };
                        for i in 3..=end {
                            put(&mut b, (sign * i, y - 1, z), "minecraft:stone").unwrap();
                            put(&mut b, (sign * i, y, z), DUST).unwrap();
                        }
                        put(&mut b, (sign * (end + 1), y, z), "minecraft:stone").unwrap();
                        let p = (sign * (end + 2), y, z);
                        let s = if j == 6 {
                            LEVER.replace("west", "east")
                        } else {
                            LEVER.to_string()
                        };
                        put(&mut b, p, &s).unwrap();
                        levers.push(f.along(p));
                    }
                    for x in 3..=5 {
                        put(&mut b, (x, base, 3), "minecraft:stone").unwrap();
                        put(&mut b, (x, base + 1, 3), DUST).unwrap();
                    }
                }
                let mut rot = Build::default();
                for (p, s) in &b.cells {
                    put(&mut rot, f.along(*p), &f.state(s)).unwrap();
                }
                let mut sim = simulate(&rot, 1000).unwrap();
                sim.sim.discard_recording();
                let mut last = 0usize;
                for a in 0usize..128 {
                    for change in 0usize..7 {
                        for state in [a, a ^ (1 << change)] {
                            let mut bit = 7;
                            for k in 0usize..7 {
                                if (last ^ state) & (1 << k) != 0 {
                                    bit = k;
                                    for i in [k, 7 + k] {
                                        let (x, y, z) = levers[i];
                                        sim.use_block(x, y, z);
                                    }
                                }
                            }
                            let data = if state & 64 != 0 { state } else { state >> 3 };
                            let want = if data & 2 == 0 {
                                data & 1 != 0
                            } else {
                                data & 4 != 0
                            };
                            for tick in 1..=14 {
                                sim.run_gt(1);
                                for y in [1, 5] {
                                    let (x, h, z) = f.along((3, y, 3));
                                    let power = sim.power(x, h, z);
                                    if (want && power < 12) || (!want && power != 0) {
                                        if (last ^ state).count_ones() == 1 {
                                            worst[bit] = worst[bit].max(tick + 1);
                                        }
                                        if tick == 14 {
                                            panic!("level {level} orientation {orientation} state {state:07b} from {last:07b} want {want} power {power}");
                                        }
                                    }
                                }
                            }
                            last = state;
                        }
                    }
                }
            }
        }
        assert_eq!(worst, [6, 6, 6, 6, 6, 6, 8]);
    }
}
#[cfg(test)]
mod eligibility {
    use super::*;
    #[test]
    fn requested_or_shared_lanes_are_kept() {
        let text = ".inputs a b c d s t\n.outputs y\n.names s a b u\n01- 1\n1-1 1\n.names s c d v\n01- 1\n1-1 1\n.names t u v y\n01- 1\n1-1 1\n";
        let parsed = crate::blif::parse_blif(text).unwrap();
        let (nodes, _) = crate::blif::fold(&parsed).unwrap();
        let mut lanes = crate::LaneLayout::infer(vec![], vec![]);
        let count = |source: &[(String, Node)], outputs: &[String], layout: &crate::LaneLayout| {
            paired_selectors(source, &parsed.inputs, outputs, &[], layout).len()
        };
        assert_eq!(count(&nodes, &parsed.outputs, &lanes), 1);
        assert_eq!(count(&nodes, &["u".to_owned()], &lanes), 0);
        let mut shared = nodes.clone();
        shared.push(("tap".into(), (vec!["v".into()], vec![false, true], 0)));
        assert_eq!(count(&shared, &parsed.outputs, &lanes), 0);
        lanes.buses.push(vec!["u".into()]);
        assert_eq!(count(&nodes, &parsed.outputs, &lanes), 0);
        lanes.buses.clear();
        lanes.regions[0].push(vec!["v".into()]);
        assert_eq!(count(&nodes, &parsed.outputs, &lanes), 0);
    }
}
