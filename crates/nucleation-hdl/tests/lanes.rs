//! Word placement is independent of the CPU example and signal names.
use nucleation_hdl::{plan_lanes, LaneLayout, PlanOptions, PortLayout};

fn word(prefix: &str) -> Vec<String> {
    (0..4).map(|i| format!("{prefix}[{i}]")).collect()
}

// A recirculating word with masks on its return path. The latch
// consumes one interface directly and drives the other.
fn fabric(reverse: bool) -> (String, PortLayout, LaneLayout) {
    let mut panel = PortLayout::from([("edge".into(), (0, -1))]);
    let mut text = format!(
        ".inputs edge {}\n.outputs {}\n",
        word("mask").join(" "),
        word("stored").join(" ")
    );
    for i in 0..4 {
        let row = if reverse { 3 - i } else { i };
        panel.insert(format!("mask[{i}]"), (1, row));
        panel.insert(format!("stored[{i}]"), (2, row));
        text+=&format!(".latch back[{i}] stored[{i}] re edge 0\n.names stored[{i}] mask[{i}] back[{i}]\n01 1\n10 1\n");
    }
    let spec = LaneLayout::infer(word("stored"), vec![word("stored"), word("back")]);
    (text, panel, spec)
}

#[test]
fn bit_order_tracks_the_panel_and_each_lane_is_contiguous() {
    for reverse in [false, true] {
        let (text, panel, spec) = fabric(reverse);
        let (c, r) = plan_lanes(&text, "loop", &panel, &spec, &PlanOptions::default()).unwrap();
        assert_eq!(r.runs.len(), 8);
        assert_eq!(r.sites.len(), 8);
        let mut cells = std::collections::BTreeSet::new();
        for run in &r.runs {
            let (x, y, z) = run.start;
            let (u, v, w) = run.finish;
            assert_eq!((x, y), (u, v));
            assert_eq!(z < w, run.bus == 0);
            assert_eq!(y, c.probes[&c.comp.vid(&spec.anchors[run.bit], 1)].1);
            let first = &r.runs[run.bus * 4];
            assert_eq!((x, z, w), (first.start.0, first.start.2, first.finish.2));
            assert_eq!(
                y - first.start.1,
                run.bit as i32 * if reverse { -9 } else { 9 }
            );
            let mut repeats = 0;
            for i in z.min(w)..=z.max(w) {
                let p = (x, y, i);
                assert!(cells.insert(p));
                let state = &c.build.cells[&p];
                if state.starts_with("minecraft:repeater") {
                    assert!(state.contains(if z < w {
                        "facing=north"
                    } else {
                        "facing=south"
                    }));
                    repeats += 1;
                } else {
                    assert!(state.starts_with("minecraft:redstone_wire"));
                    assert_eq!(c.build.labels[&p], run.signal);
                }
                assert_eq!(
                    &c.build.cells[&(x, y - 1, i)],
                    if run.bus == 0 {
                        "minecraft:yellow_concrete"
                    } else {
                        "minecraft:orange_concrete"
                    }
                );
            }
            // Short spans may need no repeater. Check separation instead
            // of requiring the delays of the old long channel.
            let other = &r.runs[(1 - run.bus) * 4 + run.bit];
            assert_eq!(other.start.0.abs_diff(x), 2);
            for i in z.min(w)..=z.max(w) {
                for h in [y - 1, y] {
                    assert!(!c.build.cells.contains_key(&((x + other.start.0) / 2, h, i)));
                }
            }
            let arc = r
                .arcs
                .iter()
                .find(|a| a.source == run.signal && !a.sink.starts_with("out:"))
                .unwrap();
            assert!(arc.wire_gt >= repeats * 2);
        }
        for region in 0..2 {
            let sites: Vec<_> = r
                .sites
                .iter()
                .filter(|s| s.group.unwrap().0 == region)
                .collect();
            assert_eq!(sites.len(), 4);
            for site in &sites {
                assert_eq!((site.min.0, site.min.2), (sites[0].min.0, sites[0].min.2));
                assert_eq!(site.min.1 + 1, r.runs[site.group.unwrap().2].start.1);
            }
        }
        #[cfg(feature = "mc-tick")]
        {
            let rr = nucleation_hdl::verify::verify_clocked(
                &c,
                &[0, 15, 1, 8, 10, 5, 15, 0, 7],
                64,
                600,
            )
            .unwrap();
            assert!(rr.pass(), "{rr:?}");
        }
    }
}

#[test]
fn explicit_groups_support_unindexed_nets_and_independent_pin_order() {
    let (mut text, _, mut spec) = fabric(false);
    let mut panel = PortLayout::from([("edge".into(), (0, -1))]);
    for (i, name) in ["p", "q", "r", "s"].into_iter().enumerate() {
        let other = format!("next_{name}");
        text = text
            .replace(&spec.anchors[i], name)
            .replace(&spec.buses[1][i], &other);
        panel.insert(name.into(), (0, i as i32));
        panel.insert(format!("mask[{i}]"), (1, i as i32));
        spec.anchors[i] = name.into();
        spec.buses[0][i] = name.into();
        spec.buses[1][i] = other;
    }
    spec.regions = [vec![spec.buses[0].clone()], vec![spec.buses[1].clone()]];
    let (_, a) = plan_lanes(&text, "explicit", &panel, &spec, &Default::default()).unwrap();
    let (_, b) = plan_lanes(&text, "explicit", &panel, &spec, &Default::default()).unwrap();
    assert_eq!(a.runs, b.runs);
    assert_eq!(a.sites, b.sites);
}

#[test]
fn reject_ambiguous_cuts_instead_of_silently_using_free_placement() {
    let (text, panel, spec) = fabric(false);
    let refuse = |s: &LaneLayout| plan_lanes(&text, "bad", &panel, s, &Default::default()).is_err();
    let mut s = spec.clone();
    s.anchors.swap(1, 2);
    assert!(refuse(&s));
    s = spec.clone();
    s.buses[0].swap(0, 1);
    assert!(refuse(&s));
    s = spec.clone();
    s.buses[1].pop();
    assert!(refuse(&s));
    s = spec.clone();
    s.buses.pop();
    assert!(refuse(&s));
    s = spec.clone();
    s.buses.push(word("back"));
    assert!(refuse(&s));
    s = spec;
    s.regions = [vec![word("stored"), word("back")], vec![]];
    assert!(refuse(&s));
}
