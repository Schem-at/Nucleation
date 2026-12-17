//! The mapper recognizes selector truth tables independently of their names.
use nucleation_hdl::{plan_blif, PortLayout};

#[test]
fn all_selector_permutations_map_to_one_gate() {
    let pins = PortLayout::from([
        ("a".into(), (0, 0)),
        ("b".into(), (0, 1)),
        ("c".into(), (0, 2)),
        ("f".into(), (1, 1)),
    ]);
    for sel in 0..3 {
        for low in 0..3 {
            if sel == low {
                continue;
            }
            let high = 3 - sel - low;
            let mut text = ".inputs a b c\n.outputs f\n.names a b c f\n".to_owned();
            // List individual minterms instead of the usual two cubes.
            for input in 0u8..8 {
                let bit = |index: usize| (input >> index) & 1;
                if bit(if bit(sel) == 0 { low } else { high }) != 0 {
                    text += &format!("{}{}{} 1\n", bit(0), bit(1), bit(2));
                }
            }
            let (_c, r) = plan_blif(&text, "test", &pins, &Default::default()).unwrap();
            assert_eq!(r.sites.len(), 1);
            let s = &r.sites[0];
            assert_eq!(
                (s.max.0 - s.min.0, s.max.1 - s.min.1, s.max.2 - s.min.2),
                (6, 1, 6)
            );
            #[cfg(feature = "mc-tick")]
            {
                let rr = nucleation_hdl::verify::verify(&_c, &[0, 1, 3, 2, 6, 7, 5, 4, 0, 7], 300)
                    .unwrap();
                assert!(rr.pass(), "{rr:?}");
            }
        }
    }
}
