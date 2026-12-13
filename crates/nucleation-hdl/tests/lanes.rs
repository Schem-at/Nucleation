//! Word placement is independent of the CPU example and signal names.
use nucleation_hdl::{plan_lanes, plan_lanes_rear, LaneLayout, PlanOptions, PortLayout};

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
fn rear_inputs_keep_the_clock_and_lamps_accessible_on_the_front() {
    for reverse in [false, true] {
        let (text, panel, spec) = fabric(reverse);
        let plan = PlanOptions::default();
        let (front, _) = plan_lanes(&text, "front", &panel, &spec, &plan).unwrap();
        let (rear, _) = plan_lanes_rear(&text, "rear", &panel, &spec, &plan).unwrap();
        let wall = rear.stats.bounds.1 .0;
        assert_eq!(rear.clock.as_ref().unwrap().lever.0, 0);
        assert_eq!(rear.levers.len(), 4);
        assert!(wall > 3);
        for ((name, p), (before, q)) in rear.levers.iter().zip(&front.levers) {
            let (x, y, z) = *p;
            let (a, b, c) = *q;
            assert_eq!(name, before);
            assert_eq!((a, x, y, z), (0, wall, b, c));
            assert!(rear.build.cells[&(x, y, z)].contains("facing=east"));
            assert!(rear.build.cells[&(x - 2, y, z)].contains("repeater[facing=east"));
        }
        for name in &spec.anchors {
            let id = rear.comp.vid(name, 1);
            let (_, y, z) = rear.probes[&id];
            assert!(rear.build.cells[&(0, y, z)].contains("redstone_lamp"));
        }
        #[cfg(feature = "mc-tick")]
        {
            let report = nucleation_hdl::verify::verify_clocked(
                &rear,
                &[0, 15, 1, 8, 10, 5, 15, 0, 7],
                64,
                600,
            )
            .unwrap();
            assert!(report.pass(), "{report:?}");
        }
    }
}

#[test]
fn bit_order_tracks_the_panel_and_each_lane_is_contiguous() {
    for reverse in [false, true] {
        let (text, panel, spec) = fabric(reverse);
        let (c, r) = plan_lanes(&text, "loop", &panel, &spec, &PlanOptions::default()).unwrap();
        assert_eq!(r.candidates[r.selected].row_pitch, 4);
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
                run.bit as i32 * if reverse { -4 } else { 4 }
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

#[test]
fn volume_search_keeps_the_winning_geometry_across_row_pitches() {
    let (text, panel, spec) = fabric(false);
    let options = PlanOptions {
        objective: nucleation_hdl::Objective::Volume,
        ..Default::default()
    };
    let (c, r) = plan_lanes(&text, "loop", &panel, &spec, &options).unwrap();
    for pitch in [4, 6, 9] {
        assert!(r
            .candidates
            .iter()
            .any(|candidate| candidate.row_pitch == pitch));
    }
    let best = &r.candidates[r.selected];
    assert_eq!(best.blocks, c.build.cells.len());
    assert_eq!(best.row_pitch, r.runs[1].start.1 - r.runs[0].start.1);
    assert_eq!(
        best.volume,
        r.candidates.iter().map(|v| v.volume).min().unwrap()
    );
    let ((x, y, z), (u, v, w)) = c.build.bounds();
    assert_eq!(
        best.volume,
        ((u - x + 1) * (v - y + 1) * (w - z + 1)) as u64
    );
    let capped = PlanOptions {
        max_volume: Some(best.volume - 1),
        ..options
    };
    assert!(plan_lanes(&text, "loop", &panel, &spec, &capped).is_err());
}

#[test]
fn tall_repeated_gates_fall_back_without_moving_their_output_contact() {
    let (mut text, mut panel, spec) = fabric(false);
    text = text.replacen(
        ".inputs edge",
        &format!(
            ".inputs edge {} {}",
            word("a").join(" "),
            word("b").join(" ")
        ),
        1,
    );
    for bit in 0..4 {
        panel.insert(format!("a[{bit}]"), (3, bit));
        panel.insert(format!("b[{bit}]"), (4, bit));
        text = text.replace(
            &format!("mask[{bit}] back[{bit}]\n01 1\n10 1"),
            &format!("mask[{bit}] a[{bit}] b[{bit}] back[{bit}]\n0000 1\n1111 1"),
        );
    }
    let (c, r) = plan_lanes(&text, "tall", &panel, &spec, &PlanOptions::default()).unwrap();
    assert_eq!(r.candidates[r.selected].row_pitch, 9);
    for run in &r.runs[4..] {
        let site = r.sites.iter().find(|s| s.signal == run.signal).unwrap();
        assert_eq!(site.max.1, run.start.1 + 6);
        assert_eq!(c.probes[&run.signal].1, site.max.1);
    }
}

#[test]
fn carry_taps_share_a_parallel_path_only_in_ascending_word_order() {
    // Arbitrarily named signals. Pass a word through the channel and
    // use it to set, clear or retain the preceding result.
    for reverse in [false, true] {
        let mut text = format!(
            ".inputs initial {} {}\n.outputs {}\n",
            word("x").join(" "),
            word("keep").join(" "),
            word("flag").join(" ")
        );
        let mut panel = PortLayout::from([("initial".into(), (0, 0))]);
        let mut prev = "initial".to_string();
        for i in 0..4 {
            let row = if reverse { 3 - i } else { i };
            for (col, name) in [(1, "x"), (2, "keep"), (3, "flag")] {
                panel.insert(format!("{name}[{i}]"), (col, row));
            }
            text += &format!(".names x[{i}] set[{i}]\n0 1\n");
            // Permute the truth table arguments at every step.
            text += &match i % 3 {
                0 => format!(".names keep[{i}] {prev} set[{i}] flag[{i}]\n--1 1\n11- 1\n"),
                1 => format!(".names set[{i}] keep[{i}] {prev} flag[{i}]\n1-- 1\n-11 1\n"),
                _ => format!(".names {prev} set[{i}] keep[{i}] flag[{i}]\n-1- 1\n1-1 1\n"),
            };
            prev = format!("flag[{i}]");
        }
        let lanes = LaneLayout::infer(word("flag"), vec![word("set")]);
        let (c, r) = plan_lanes(&text, "flags", &panel, &lanes, &Default::default()).unwrap();
        if reverse {
            assert!(r.carry_stacks.is_empty());
        } else {
            let ids: Vec<_> = word("flag").iter().map(|n| c.comp.vid(n, 1)).collect();
            assert_eq!(r.carry_stacks, [ids[..3].to_vec()]);
            let taps: Vec<_> = r.arcs.iter().filter(|a| a.sink == ids[2]).collect();
            assert_eq!(taps.len(), 7);
            assert!(taps.iter().all(|a| a.gate_gt == 6));
            assert!(taps.iter().any(|a| a.source == c.comp.vid("initial", 1)));
            assert!(r
                .arcs
                .iter()
                .any(|a| a.sink == ids[3] && a.source == ids[2]));
        }
        #[cfg(feature = "mc-tick")]
        {
            let changes: Vec<_> = (0..512).map(|n| n ^ (n >> 1)).collect();
            let report = nucleation_hdl::verify::verify(&c, &changes, 500).unwrap();
            assert!(report.pass(), "{report:?}");
        }
    }
}
