//! The physical selector can share the internal data stage without
//! consuming outputs, duplicated fanout, or explicitly assigned lanes.
use nucleation_hdl::{plan_lanes, LaneLayout, PortLayout};

#[test]
fn paired_mux_keeps_internal_probes() {
    let inputs = ["a", "b", "c", "d", "s", "t", "en"];
    let mut text = format!(".inputs {}\n.outputs y[0] y[1]\n", inputs.join(" "));
    let mut panel = PortLayout::new();
    for (i, s) in inputs.iter().enumerate() {
        panel.insert(s.to_string(), (i as i32 + 1, 0));
    }
    for (i, (lo, hi)) in [("a b", "c d"), ("d c", "b a")].iter().enumerate() {
        panel.insert(format!("y[{i}]"), (0, i as i32));
        text+=&format!(".names s {lo} bottom{i}\n01- 1\n1-1 1\n.names {hi} s top{i}\n1-0 1\n-11 1\n.names t bottom{i} top{i} q[{i}]\n01- 1\n1-1 1\n.names q[{i}] en y[{i}]\n11 1\n");
    }
    let word = |key: &str| vec![format!("{key}[0]"), format!("{key}[1]")];
    let layout = LaneLayout::infer(word("y"), vec![word("q")]);
    let (c, r) = plan_lanes(&text, "mux", &panel, &layout, &Default::default()).unwrap();
    assert_eq!(r.sites.len(), 4);
    for name in ["bottom0", "top0", "bottom1", "top1"] {
        let p = c.probes[&c.comp.vid(name, 1)];
        assert_eq!(c.build.cells[&p], nucleation_hdl::pla::DUST);
    }
    #[cfg(feature = "mc-tick")]
    {
        let cases = (0..128).map(|n| n ^ (n >> 1)).collect::<Vec<_>>();
        let sim = nucleation_hdl::verify::verify(&c, &cases, 300).unwrap();
        assert!(sim.pass(), "{sim:?}");
    }
}
