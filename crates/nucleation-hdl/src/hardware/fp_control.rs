//! Fixed redstone control circuits. Only the links between their contacts
//! use the wire router. Coordinates are physical block positions.
use super::*;
use crate::layout::{Net, Space};
use std::collections::BTreeMap;
const MASK: &str = "minecraft:green_concrete";
const RANGE: &str = "minecraft:purple_concrete";
const LIME: &str = "minecraft:lime_concrete";
const TORCH: &str = "minecraft:redstone_wall_torch[facing=east,lit=true]";

struct Controls<'a> {
    b: &'a mut Board,
    space: Space,
    nets: BTreeMap<String, Net>,
    colors: BTreeMap<String, &'static str>,
}
fn node((x, y, z): Point) -> Point {
    assert_eq!(((x - X) % 3, y % 2, (z + 20) % 3), (0, 0, 0));
    ((x - X) / 3, y / 2, (z + 20) / 3)
}

impl Controls<'_> {
    fn drive(&mut self, n: &str, p: Point, strength: u8) {
        let p = node(p);
        self.space.port(p, (-1, 0, 0));
        let net = self.nets.entry(n.into()).or_default();
        assert!(net.source.replace((p, strength)).is_none());
        self.colors.insert(n.into(), self.b.color);
    }
    fn read(&mut self, n: &str, p: Point, dir: i32) {
        let p = node(p);
        self.space.port(p, (dir, 0, 0));
        self.space.weak_sink(p);
        self.nets.entry(n.into()).or_default().sinks.push(p);
    }
    fn tap(&mut self, n: &str, (y, z): (i32, i32)) -> Result<(), HdlError> {
        for x in X + 1..X + 3 {
            self.b.dust((x, y, z), n)?;
        }
        self.drive(n, (X + 3, y, z), 13);
        Ok(())
    }
    fn send(&mut self, n: &str, (y, z): (i32, i32), label: &str) -> Result<(), HdlError> {
        self.read(n, (X + 3, y, z), -1);
        self.b.rep((X + 2, y, z), "east")?;
        self.b.dust((X + 1, y, z), label)
    }
    // A contact drives one isolated strip. An inverted literal uses a
    // side torch in place of two dust. Adjacent strips join at x+4.
    fn strip(
        &mut self,
        (x, y, z): Point,
        inputs: &[(&str, bool)],
        label: &str,
    ) -> Result<(), HdlError> {
        for (i, &(n, invert)) in inputs.iter().enumerate() {
            let w = z + 3 * i as i32;
            self.read(n, (x, y, w), 1);
            self.b.rep((x + 1, y, w), "west")?;
            if invert {
                self.b.put((x + 2, y, w), self.b.color)?;
                self.b.put((x + 3, y, w), TORCH)?;
            } else {
                for u in x + 2..=x + 3 {
                    self.b.dust((u, y, w), label)?;
                }
            }
            for v in if i == 0 { w } else { w - 2 }..=w {
                self.b.dust((x + 4, y, v), label)?;
            }
        }
        Ok(())
    }
    fn reserve(&mut self, (x, y, z): Point, depth: i32, width: i32) {
        self.space
            .reserve(node((x, y - 2, z)), node((x + depth, y + 2, z + width)));
    }
    fn merge(
        &mut self,
        (x, y, z): Point,
        n: &str,
        inputs: &[(&str, bool)],
    ) -> Result<(), HdlError> {
        self.reserve((x, y, z), 6, 3 * (inputs.len() as i32 - 1));
        self.strip((x, y, z), inputs, &format!("{n}.or"))?;
        self.b.rep((x + 5, y, z), "west")?;
        self.drive(n, (x + 6, y, z), 15);
        Ok(())
    }
    fn nor(
        &mut self,
        (x, y, z): Point,
        n: &str,
        inputs: [(&str, bool); 2],
    ) -> Result<(), HdlError> {
        self.reserve((x, y, z), 9, 3);
        self.strip((x, y, z), &inputs, &format!("{n}.reject0"))?;
        self.b.rep((x + 5, y, z + 3), "west")?;
        self.b.put((x + 6, y, z + 3), self.b.color)?;
        self.b.put((x + 7, y, z + 3), TORCH)?;
        self.b.dust((x + 8, y, z + 3), n)?;
        self.drive(n, (x + 9, y, z + 3), 14);
        Ok(())
    }
    // Take the other branch of the same five-bit bus to the selectors.
    fn position(&mut self, i: i32) -> Result<(), HdlError> {
        self.b.color = P;
        let n = format!("clz{i}");
        let y = 30 + 2 * i;
        self.b.dust((115, y, 64), &n)?;
        for z in 64..=78 {
            if z == 65 {
                self.b.rep((116, y, z), "north")?;
            } else {
                self.b.dust((116, y, z), &n)?;
            }
        }
        Ok(())
    }
    fn distance(&mut self, i: i32) -> Result<(), HdlError> {
        self.b.color = RANGE;
        let y = 30 + 2 * i;
        let z = 84 + 2 * (i % 2);
        let n = format!("bias{i}");
        let start = 104 + 2 * (i % 2);
        let end = if i < 6 { 114 } else { 117 };
        for x in start..=end {
            let h = y - (114 - x).clamp(0, 112 - start);
            if x == start || x == 105 || x == 116 {
                // The odd bias ramp rises diagonally under this crossing.
                if x == 105 {
                    self.b.color = GLASS;
                }
                self.b.rep((x, h, z), "west")?;
                self.b.color = RANGE;
            } else {
                self.b.dust((x, h, z), &n)?;
            }
        }
        for w in z + 1..=86 {
            self.b.dust((end, y, w), &n)?;
        }
        if i >= 6 {
            self.b.dust((117, y, 87), &n)?;
            self.b.dust((117, y, 88), &n)?;
            self.b.rep((118, y, 88), "west")?;
            self.b.dust((119, y, 88), &n)?;
            self.drive(&n, (120, y, 88), 14);
        } else {
            for x in 115..=116 {
                self.b.dust((x, y, 86), &n)?;
            }
        }
        Ok(())
    }
    fn selector_bank(&mut self) -> Result<(), HdlError> {
        self.space.reserve(node((120, 22, 52)), node((126, 42, 85)));
        self.space.reserve(node((120, 28, 85)), node((120, 40, 88)));
        self.space
            .reserve(node((120, 20, 85)), node((123, 36, 139)));
        for i in 0..8 {
            self.distance(i)?;
        }
        for i in 0..5 {
            self.position(i)?;
        }
        // One subnormal rail serves both terms of every selector.
        self.b.color = SELECT;
        self.read("sub", (129, 28, 82), -1);
        self.b.rep((128, 28, 82), "east")?;
        for x in 118..128 {
            self.b.dust((x, 28, 82), "sub")?;
        }
        self.b.rep((117, 28, 82), "east")?;
        self.b.color = GLASS;
        for h in 28..=40 {
            self.b.dust((116 - h % 2, h, 82), "sub")?;
        }
        self.b.color = SELECT;
        for s in stages() {
            let i = s.index;
            let y = 30 + 2 * i;
            let n = format!("shift{i}");
            // NOR(clz,sub) OR NOR(bias,!sub). Only the subnormal
            // distance can select the 32-bit stage.
            for normal in [true, false] {
                if i == 5 && normal {
                    continue;
                }
                let reject = format!("{n}.reject_{normal}");
                let (data, term) = if normal { (78, 80) } else { (86, 85) };
                self.b.rep((117, y, data), "west")?;
                if normal {
                    self.b.rep((116, y, 81), "south")?;
                    self.b.dust((116, y, 80), &reject)?;
                } else {
                    self.b.rep((116, y, 83), "north")?;
                    self.b.put((116, y, 84), SELECT)?;
                    self.b.put(
                        (116, y, 85),
                        "minecraft:redstone_wall_torch[facing=south,lit=true]",
                    )?;
                }
                self.b.dust((117, y, term), &reject)?;
                for w in data.min(term)..=data.max(term) {
                    self.b.dust((118, y, w), &reject)?;
                }
                self.b.rep((119, y, term), "west")?;
                self.b.put((120, y, term), SELECT)?;
                self.b.put((121, y, term), TORCH)?;
            }
            for w in if i == 5 { 82 } else { 80 }..=85 {
                self.b.dust((122, y, w), &format!("{n}.or"))?;
            }
            self.b.rep((123, y, 82), "west")?;

            self.stage_bus(s, y)?;
        }
        Ok(())
    }
    // Low selects travel in a single column. Turn at the stage,
    // dropping below the exponent adder as the line crosses it.
    fn stage_bus(&mut self, s: Stage, y: i32) -> Result<(), HdlError> {
        let n = format!("select_{}_false", s.index);
        let z = s.feed();
        if s.index <= 3 {
            for w in 82..=z {
                if (w - 82) % 15 == 14 && w != z {
                    self.b.rep((124, y, w), "north")?;
                } else {
                    self.b.dust((124, y, w), &n)?;
                }
            }
            self.b.rep((123, y, z), "east")?;
            for x in 110..=122 {
                self.b.dust((x, y - (122 - x).min(10), z), &n)?;
            }
        } else if s.index == 4 {
            for w in z..=82 {
                self.b.dust((124, y + (80 - w).clamp(0, 2), w), &n)?;
            }
            for x in 118..124 {
                if x == 119 {
                    self.b.rep((x, 40, z), "east")?;
                } else {
                    self.b.dust((x, 40, z), &n)?;
                }
            }
        } else {
            self.b.dust((124, y, 82), &n)?;
            self.b.rep((125, y, 82), "west")?;
            for w in z..=82 {
                let h = 24 + (w - 58).clamp(0, 8) + (w - 70).clamp(0, 8);
                if w == 69 || w == 57 {
                    self.b.rep((126, h, w), "south")?;
                } else {
                    self.b.dust((126, h, w), &n)?;
                }
            }
            for x in 118..126 {
                self.b.dust((x, 24, z), &n)?;
            }
        }
        Ok(())
    }
    fn selects(&mut self) -> Result<(), HdlError> {
        self.b.color = P;
        self.tap("empty", (56, 76))?;
        self.selector_bank()?;
        self.b.color = RANGE;
        self.tap("sub", (48, 118))?;
        self.tap("range", (44, 136))?;
        // S is in 2..510. For a negative exponent S-152 is in
        // -150..-1, so bits 6 and 7 alone distinguish -64..-1.
        self.merge((126, 44, 94), "far", &[("bias6", true), ("bias7", true)])?;
        self.nor((126, 40, 112), "tiny", [("far", true), ("sub", true)])?;
        self.nor(
            (126, 40, 130),
            "overflow",
            [("sub", false), ("range", true)],
        )?;
        Ok(())
    }
    fn rounding(&mut self) -> Result<(), HdlError> {
        self.b.color = LOST;
        self.tap("sticky", (STICKY_Y, stages().last().unwrap().mux))?;
        self.b.color = LIME;
        self.tap("guard", window_pin(0))?;
        self.tap("odd", window_pin(1))?;
        self.merge((126, 60, 142), "tail", &[("sticky", false), ("odd", false)])?;
        self.merge(
            (126, 54, 148),
            "hold",
            &[("tail", true), ("guard", true), ("clear", false)],
        )?;
        Ok(())
    }
    fn masks(&mut self) -> Result<(), HdlError> {
        self.b.color = MASK;
        // An empty product has either a zero operand or two tiny
        // significands. In either case S <= 256, so overflow implies live.
        self.merge(
            (126, 46, 130),
            "saturate",
            &[("special", false), ("overflow", false)],
        )?;
        self.merge(
            (126, 52, 124),
            "clear",
            &[("empty", false), ("tiny", false), ("saturate", false)],
        )?;
        self.merge(
            (126, 62, 130),
            "inhibit",
            &[("sub", false), ("clear", false)],
        )?;
        for (n, (y, z)) in ["clear", "hold", "inhibit", "saturate"]
            .into_iter()
            .zip(CTRL.into_iter().chain((0..2).map(header_pin)))
        {
            let label = format!("pack_{y}_{z}");
            if y < 66 {
                self.send(n, (y, z), &label)?;
                continue;
            }
            // The high controls leave the pack logic together on two
            // parallel glass towers. Their feet face the logic at y=66.
            self.space
                .reserve(node((120, 66, z - 3)), node((123, y, z)));
            self.read(n, (123, 66, z), -1);
            self.b.dust((122, 66, z), n)?;
            self.b.rep((121, 66, z), "east")?;
            let refresh = 4;
            let mut x = 120;
            self.b.color = GLASS;
            for k in 0..=(y - 66) / 2 {
                let h = 66 + 2 * k;
                if k > 0 {
                    self.b.dust((x, h - 1, z - 1), n)?;
                }
                self.b.dust((x, h, z), n)?;
                if k > 0 && k % refresh == 0 {
                    self.b
                        .rep((121, h, z), if x == 120 { "west" } else { "east" })?;
                    x = 242 - x;
                    self.b.dust((x, h, z), n)?;
                }
            }
            debug_assert_eq!(x, 120);
            self.b.color = MASK;
            self.b.rep((119, y, z), "east")?;
            self.b.dust((118, y, z), &label)?;
        }
        Ok(())
    }
    fn finish(mut self) -> Result<(), HdlError> {
        let mut jobs: Vec<_> = self.nets.into_iter().collect();
        jobs.sort_by_key(|(_, n)| std::cmp::Reverse(n.sinks.len()));
        let mut t = Tile::default();
        self.space.route_all(&mut t.build, &jobs)?;
        for (&(x, y, z), name) in &t.build.labels {
            if let Some(block) = t.build.cells.get_mut(&(x, y - 1, z)) {
                if block == "minecraft:light_gray_concrete" {
                    *block = self.colors[name].into();
                }
            }
        }
        for ((x, y, z), block) in t.build.cells {
            self.b.put((X + x, y, z - 20), &block)?;
        }
        for ((x, y, z), name) in t.build.labels {
            self.b.t.build.labels.insert((X + x, y, z - 20), name);
        }
        Ok(())
    }
}
impl Board {
    pub(super) fn controller(&mut self) -> Result<(), HdlError> {
        let mut c = Controls {
            b: self,
            space: Space::channel(6),
            nets: BTreeMap::new(),
            colors: BTreeMap::new(),
        };
        // Keep escapes inside the existing front and back edges.
        for z in [-29, 163] {
            c.space.reserve(node((120, -20, z)), node((135, 136, z)));
        }
        c.selects()?;
        c.b.color = flags::PINK;
        c.tap("special", flags::SPECIAL)?;
        c.rounding()?;
        c.masks()?;
        c.finish()
    }
}

impl super::super::Fp32Mul {
    /// Physical sticky collector, range flags and pack controls. Hold,
    /// clear and inhibit are active high. Overflow precedes rounding.
    pub fn control_probes() -> [(&'static str, Vec<Point>); 10] {
        let contact = |(y, z)| vec![(X + 1, y, z)];
        [
            (
                "sticky",
                vec![(STICKY_X, STICKY_Y, stages().last().unwrap().mux)],
            ),
            ("sub", contact((48, 118))),
            ("tiny", vec![(135, 40, 115)]),
            ("overflow", vec![(135, 40, 133)]),
            ("clear", contact(CTRL[0])),
            ("hold", contact(CTRL[1])),
            ("nan", vec![flags::NAN_OUT]),
            ("inhibit", contact(header_pin(0))),
            ("saturate", contact(header_pin(1))),
            ("sign", vec![flags::SIGN_OUT]),
        ]
    }
}
