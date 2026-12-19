//! Isolated six-game-tick transactions for the binary32 core.
//! A matched OR starts a delay line from either operand. Feedback
//! holds the source word until the result can be sampled safely.
use super::*;
const TIMING: &str = "minecraft:light_blue_concrete";
const HOLD: &str = "minecraft:magenta_concrete";

impl super::super::Fp32Mul {
    /// Delay from simultaneously pulsing A and B to the first output tick.
    pub const PULSE_LATENCY_GT: usize = 416;
    /// Width of the input and output strobes, in game ticks.
    pub const PULSE_WIDTH_GT: usize = 6;
    /// Tested time between launches. Inputs return to zero between words.
    pub const PULSE_INTERVAL_GT: usize = 400;

    /// The same arithmetic with a hardware pulse stretcher and output gate.
    /// Start idle at zero. Pulse both buses together for PULSE_WIDTH_GT.
    /// This is transaction timing, independent of the faster Mul24 cadence.
    pub fn synchronized(self) -> Result<crate::hardware::Hardware, HdlError> {
        Ok(self.build()?.map_tile(wrap))
    }
}
fn wrap(t: Tile) -> Result<Tile, HdlError> {
    let mut b = Board { t, color: TIMING };
    b.capture("a", 18, A)?;
    b.capture("b", 4, B)?;
    b.timer()?;
    b.sample_word()?;
    Ok(b.t)
}
impl Board {
    fn delay(&mut self, p: Point, dir: &str, rt: i32) -> Result<(), HdlError> {
        debug_assert!(rt == 1 || rt == 2);
        self.on(p, &repeater(dir).replace("delay=1", &format!("delay={rt}")))
    }

    fn capture(&mut self, bus: &str, x: i32, color: &'static str) -> Result<(), HdlError> {
        let pins = self.t.inputs.remove(bus).unwrap();
        let n = "launch";
        let mut col = x + 6;
        let mut phase = [0; 32];
        let mut steps = 0;
        // Glass stairs carry the launch OR up. At a return turn,
        // the near column is already on the output side of the diode.
        for k in 0..32 {
            let y = 2 * k;
            self.color = GLASS;
            if k > 0 {
                self.dust((col, y - 1, -64), n)?;
            }
            self.dust((col, y, -63), n)?;
            let turn = k > 0 && k % 4 == 0;
            if col == x + 8 {
                self.dust((x + 6, y, -63), n)?;
                if !turn {
                    self.dust((x + 7, y, -63), n)?;
                }
            }
            phase[k as usize] = steps + i32::from(turn && col == x + 8);
            if turn {
                self.rep((x + 7, y, -63), if col == x + 6 { "west" } else { "east" })?;
                if col == x + 6 {
                    self.dust((x + 8, y, -63), n)?;
                }
                col = 2 * x + 14 - col;
                steps += 1;
            }
        }
        for (i, &pin) in pins.iter().enumerate() {
            let y = 2 * i as i32;
            assert_eq!(pin, (x, y, -51));
            self.t.build.cells.remove(&pin);
            self.color = color;
            self.input(bus, x, y, -63)?;
            self.rep((x, y, -62), "north")?;
            self.dust((x, y, -61), &format!("{bus}.set{i}"))?;
            self.rep((x, y, -60), "north")?;
            let q = format!("{bus}.q{i}");
            for z in -59..=-56 {
                self.dust((x, y, z), &q)?;
            }
            self.rep((x, y, -55), "north")?;
            for z in -54..=-52 {
                self.dust((x, y, z), &q)?;
            }
            self.rep((x, y, -51), "north")?;
            // A two-redstone-tick loop captures the set pulse. The
            // return comparator breaks the loop when reset reaches it.
            self.color = HOLD;
            for u in x - 2..x {
                self.dust((u, y, -56), &q)?;
            }
            self.on(
                (x - 2, y, -57),
                "minecraft:comparator[facing=south,mode=subtract,powered=false]",
            )?;
            for z in -59..=-58 {
                self.dust((x - 2, y, z), &format!("{bus}.feedback{i}"))?;
            }
            self.rep((x - 1, y, -59), "west")?;
            self.rep((x - 3, y, -57), "west")?;
            self.color = TIMING;
            // The B collector has one extra repeater at the horizontal join.
            let mut delay = phase[i] + 2 + i32::from(bus == "a");
            for d in 1..=5 {
                if d == 1 || d == 5 || delay > 1 {
                    let rt = if d == 5 { delay } else { (delay - 1).min(2) };
                    self.delay((x + d, y, -63), "west", rt)?;
                    delay -= rt;
                } else {
                    self.dust((x + d, y, -63), &format!("{bus}.fire{i}"))?;
                }
            }
        }
        // The reset can arrive at different levels on different ticks.
        // Each feedback loop clears before the next transaction.
        let mut col = x - 4;
        let reset = "commit";
        for i in 0..32 {
            let y = 2 * i;
            self.color = GLASS;
            if i > 0 {
                self.dust((col, y - 1, -58), reset)?;
            }
            self.dust((col, y, -57), reset)?;
            if i > 0 && i % 4 == 2 {
                self.rep((x - 5, y, -57), if col == x - 4 { "east" } else { "west" })?;
                col = 2 * x - 10 - col;
                self.dust((col, y, -57), reset)?;
            } else if col != x - 4 {
                self.dust((x - 5, y, -57), reset)?;
                self.dust((x - 4, y, -57), reset)?;
            }
        }
        self.color = TIMING;
        self.rep((x + 8, 62, -62), "north")?;
        for z in -61..=-59 {
            self.dust((x + 8, 62 + z + 61, z), n)?;
        }
        Ok(())
    }
    fn timer(&mut self) -> Result<(), HdlError> {
        self.color = TIMING;
        for x in 13..26 {
            if x == 13 {
                self.rep((x, 64, -59), "west")?;
            } else {
                self.dust((x, 64, -59), "launch")?;
            }
        }
        self.rep((27, 64, -59), "west")?;
        // Fold the delay line down beside the input columns. Every
        // row has nine repeaters, and the four-block turns are passive.
        for row in 0..17 {
            let y = 64 - 4 * row;
            let (start, dir, z) = if row % 2 == 0 {
                (28, 1, -59)
            } else {
                (38, -1, -55)
            };
            if row == 0 {
                self.dust((start, y, z), "commit")?;
            }
            for k in 1..=9 {
                self.rep(
                    (start + k * dir, y, z),
                    if dir == 1 { "west" } else { "east" },
                )?;
            }
            for j in 0..=4 {
                self.dust((start + 10 * dir, y - j, z + j * dir), "commit")?;
            }
        }
        self.dust((38, -4, -54), "commit")?;
        // Split below the front face. Delay reset separately so even
        // the fastest path through the sign logic cannot enter the window.
        for x in 0..=110 {
            if x == 5 || (19..=33).contains(&x) {
                self.rep((x, -4, -53), "east")?;
            } else if matches!(x, 40 | 54 | 68 | 82 | 96) {
                self.delay((x, -4, -53), "west", if x <= 68 { 2 } else { 1 })?;
            } else {
                self.dust((x, -4, -53), "commit")?;
            }
        }
        for x in [0, 14] {
            for z in -56..=-54 {
                self.dust((x, -57 - z, z), "commit")?;
            }
        }
        for z in -52..=162 {
            if (z + 52) % 14 == 0 {
                self.rep((110, -4, z), "north")?;
            } else {
                self.dust((110, -4, z), "commit")?;
            }
        }
        self.put((110, -4, 163), TIMING)?;
        self.put(
            (110, -4, 164),
            "minecraft:redstone_wall_torch[facing=south,lit=true]",
        )?;
        Ok(())
    }
    fn sample_word(&mut self) -> Result<(), HdlError> {
        // The window rises beside the result. Longer horizontal delays
        // on the low bits cancel the repeaters still above their taps.
        let mut x = 110;
        let mut phase = 0;
        let mut pins = Vec::new();
        for k in 0..=64 {
            let y = 2 * k - 4;
            self.color = GLASS;
            if k > 0 {
                self.dust((x, y - 1, 166), "closed")?;
            }
            self.dust((x, y, 165), "closed")?;
            let turn = k > 0 && k % 4 == 0 && k < 64;
            let tap = phase + i32::from(turn && x == 112);
            if turn {
                self.rep((111, y, 165), if x == 110 { "west" } else { "east" })?;
                x = 222 - x;
                self.dust((x, y, 165), "closed")?;
                phase += 1;
            } else if k >= 33 && x == 112 {
                self.dust((111, y, 165), "closed")?;
                self.dust((110, y, 165), "closed")?;
            }
            if k < 33 {
                continue;
            }
            self.color = TIMING;
            let mut delay = 17 - tap;
            for u in (102..=109).rev() {
                if delay > 1 || u == 102 {
                    let rt = if u == 102 { delay } else { (delay - 1).min(2) };
                    self.delay((u, y, 165), "east", rt)?;
                    delay -= rt;
                } else {
                    self.dust((u, y, 165), "closed")?;
                }
            }
            self.color = "minecraft:lime_concrete";
            for z in 161..=163 {
                self.dust((101, y, z), &format!("y_{}", k - 33))?;
            }
            self.rep((101, y, 164), "north")?;
            self.on((101, y, 165), SUB)?;
            self.dust((101, y, 166), &format!("result_{}", k - 33))?;
            pins.push((101, y, 166));
        }
        self.t.outputs.insert("y".into(), pins);
        Ok(())
    }
}
