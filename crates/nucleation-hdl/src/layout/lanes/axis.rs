//! Choose one bit-order axis for a channel, including its return words.
use super::{Graph, HdlError, Point};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Axis {
    Vertical,
    Horizontal,
}

impl Axis {
    fn along(self, (_, y, z): Point) -> i32 {
        match self {
            Self::Vertical => y,
            Self::Horizontal => z,
        }
    }

    fn across(self, (_, y, z): Point) -> i32 {
        match self {
            Self::Vertical => z,
            Self::Horizontal => y,
        }
    }

    fn regular(self, points: &[Point]) -> bool {
        let stride = self.along(points[1]) - self.along(points[0]);
        stride != 0
            && points.windows(2).all(|w| {
                self.along(w[1]) - self.along(w[0]) == stride
                    && self.across(w[1]) == self.across(w[0])
            })
    }

    // Find opposite-panel words by their actual links to a placed word.
    // A clock, carry tap or one unrelated pin must not rotate a channel.
    fn opposite(
        self,
        g: &Graph,
        pins: &[Point],
        anchors: &[usize],
        inputs: usize,
        groups: &[Option<(usize, usize, usize)>],
    ) -> Option<Vec<Point>> {
        let output_anchors = anchors[0] >= inputs;
        if anchors.iter().any(|&p| (p >= inputs) != output_anchors) {
            return None;
        }
        let mut lines = BTreeMap::new();
        for &(u, v) in &g.edges {
            let (pin, gate) = if output_anchors { (u, v) } else { (v, u) };
            if pin >= pins.len() || (pin < inputs) != output_anchors || gate < pins.len() {
                continue;
            }
            let Some((region, word, bit)) = groups[gate - pins.len()] else {
                continue;
            };
            let key = (region, word, self.across(pins[pin]));
            let bits = lines.entry(key).or_insert_with(BTreeMap::new);
            bits.insert(bit, pins[pin]);
        }
        lines
            .into_values()
            .filter(|b| b.len() == anchors.len())
            .map(|bits| bits.into_values().collect::<Vec<_>>())
            .find(|points| self.regular(points))
    }

    pub(super) fn choose(
        g: &Graph,
        pins: &[Point],
        anchors: &[usize],
        inputs: usize,
        groups: &[Option<(usize, usize, usize)>],
    ) -> Result<(Self, Vec<i32>, i32), HdlError> {
        let mut points: Vec<_> = anchors.iter().map(|&i| pins[i]).collect();
        let axis = if Self::Vertical.regular(&points) {
            Self::Vertical
        } else if Self::Horizontal.regular(&points) {
            // A vertical stack can turn in X/Z without transposing its
            // lanes. Keep both horizontal ends on their common axis.
            if let Some(column) = Self::Vertical
                .opposite(g, pins, anchors, inputs, groups)
                .filter(|_| {
                    Self::Horizontal
                        .opposite(g, pins, anchors, inputs, groups)
                        .is_none()
                })
            {
                points = column;
                Self::Vertical
            } else {
                Self::Horizontal
            }
        } else {
            return Err(HdlError::Layout(
                "anchors must form one regularly spaced row or column".into(),
            ));
        };
        Ok((
            axis,
            points.iter().map(|&p| axis.along(p)).collect(),
            axis.across(points[0]),
        ))
    }
}

#[cfg(test)]
mod tests {
    use crate::layout::{plan_lanes, plan_lanes_rear, LaneLayout, PortLayout};

    // A feedback loop with unindexed nets. The clock drives every bit
    // and must not count as a vertical data word.
    fn loopback() -> (String, LaneLayout) {
        let mut text = String::from(".inputs edge a b c d\n.outputs p q r s\n");
        for (input, q) in [("a", "p"), ("b", "q"), ("c", "r"), ("d", "s")] {
            text += &format!(".latch n{q} {q} re edge 0\n.names {q} {input} n{q}\n01 1\n10 1\n");
        }
        let out = ["p", "q", "r", "s"].map(String::from).to_vec();
        let next = out.iter().map(|n| format!("n{n}")).collect::<Vec<_>>();
        (
            text,
            LaneLayout {
                anchors: out.clone(),
                regions: [vec![out.clone()], vec![next.clone()]],
                buses: vec![out, next],
            },
        )
    }

    #[test]
    fn flat_endpoints_preserve_bit_order_across_both_directions() {
        let (text, spec) = loopback();
        for sign in [1, -1] {
            let plan = if sign == 1 {
                plan_lanes
            } else {
                plan_lanes_rear
            };
            let mut pins = PortLayout::from([("edge".into(), (-4, -1))]);
            for (i, input) in ["a", "b", "c", "d"].into_iter().enumerate() {
                let col = i as i32 * sign;
                pins.insert(input.into(), (col, 0));
                pins.insert(spec.anchors[i].clone(), (col, 1));
            }
            let (chip, report) = plan(&text, "flat", &pins, &spec, &Default::default()).unwrap();
            assert_eq!(report.runs.len(), 8);
            let mut seen = std::collections::BTreeSet::new();
            for r in &report.runs {
                let (x, y, z) = r.start;
                let (end, h, k) = r.finish;
                let pin = &spec.anchors[r.bit];
                assert_eq!(chip.probes[&chip.comp.vid(pin, 1)].2, z);
                assert_eq!((y, z), (h, k));
                assert_eq!(x < end, r.bus == 0);
                assert_eq!(y, report.runs[4 * r.bus].start.1);
                assert_eq!(z - report.runs[0].start.2, r.bit as i32 * sign * 6);
                for at in x.min(end)..=x.max(end) {
                    assert!(seen.insert((at, y, z)));
                    assert_eq!(
                        &chip.build.cells[&(at, y - 1, z)],
                        if r.bus == 0 {
                            "minecraft:yellow_concrete"
                        } else {
                            "minecraft:orange_concrete"
                        }
                    );
                }
            }
            #[cfg(feature = "mc-tick")]
            {
                let checked =
                    crate::verify::verify_clocked(&chip, &[0, 15, 1, 8, 10, 5, 15, 0, 7], 64, 600)
                        .unwrap();
                assert!(checked.pass(), "{checked:?}");
            }
        }
    }

    #[test]
    fn a_connected_column_takes_the_turn_for_the_entire_loop() {
        let (text, spec) = loopback();
        let mut pins = PortLayout::from([("edge".into(), (-1, -1))]);
        for (i, input) in ["a", "b", "c", "d"].into_iter().enumerate() {
            pins.insert(input.into(), (-1, 3 - i as i32));
            pins.insert(spec.anchors[i].clone(), (i as i32, 4));
        }
        let (chip, report) = plan_lanes(&text, "turn", &pins, &spec, &Default::default()).unwrap();
        for r in &report.runs {
            assert_eq!(r.start.1, chip.levers[r.bit].1 .1);
            assert_eq!(r.start.0, r.finish.0);
            assert_eq!(r.start.0, report.runs[4 * r.bus].start.0);
            assert_eq!(r.start.2 < r.finish.2, r.bus == 0);
        }
        #[cfg(feature = "mc-tick")]
        {
            let checked =
                crate::verify::verify_clocked(&chip, &[15, 0, 10, 5, 1, 2, 4, 8], 64, 600).unwrap();
            assert!(checked.pass(), "{checked:?}");
        }
    }
}
