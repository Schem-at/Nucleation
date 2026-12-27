//! Coordinates increase east, up and south. Delays here are redstone ticks.
use crate::{BuiltTile, Point};

pub const SOLID: &str = "minecraft:light_blue_concrete";
pub const GLASS: &str = "minecraft:glass";
pub const DUST: &str = "minecraft:redstone_wire[east=side,north=side,power=0,south=side,west=side]";
// The sign encodes direction. Magnitude 1 moves on X and 2 moves on Z.
// A repeater's block-state facing points back toward its input.
pub const E: i32 = 1;
pub const W: i32 = -1;
pub const N: i32 = -2;
pub const S: i32 = 2;
pub fn y(b: i32) -> i32 {
    5 + 2 * b
}
pub fn step((x, h, z): Point, d: i32, n: i32) -> Point {
    (x + (d % 2) * n, h, z + d / 2 * n)
}
fn facing(d: i32) -> &'static str {
    match d {
        E => "east",
        W => "west",
        N => "north",
        S => "south",
        _ => unreachable!(),
    }
}
#[derive(Default)]
pub struct Board(pub BuiltTile);
impl Board {
    #[track_caller]
    pub fn put(&mut self, p: Point, s: &str) {
        assert!(p.0 >= 0 && p.1 >= 0 && p.2 >= 0, "{p:?}");
        if let Some(old) = self.0.blocks.insert(p, s.into()) {
            panic!("collision {p:?} {old} vs {s}");
        }
        let d = &mut self.0.dims;
        *d = (d.0.max(p.0 + 1), d.1.max(p.1 + 1), d.2.max(p.2 + 1));
    }
    #[track_caller]
    pub fn device(&mut self, p: Point, s: &str, floor: &str) {
        self.put((p.0, p.1 - 1, p.2), floor);
        self.put(p, s);
    }
    #[track_caller]
    pub fn dust(&mut self, p: Point) {
        self.device(p, DUST, SOLID)
    }
    #[track_caller]
    pub fn glass(&mut self, p: Point) {
        self.device(p, DUST, GLASS)
    }
    #[track_caller]
    pub fn rep(&mut self, p: Point, d: i32, t: i32) {
        assert!((1..=4).contains(&t), "{p:?} {t}");
        self.put((p.0, p.1 - 1, p.2), SOLID);
        self.crossing(p, d, t);
    }
    // The block below a crossing already carries the perpendicular bus.
    #[track_caller]
    pub fn crossing(&mut self, p: Point, d: i32, t: i32) {
        self.put(
            p,
            &format!(
                "minecraft:repeater[delay={t},facing={},locked=false,powered=false]",
                facing(-d)
            ),
        );
    }
    #[track_caller]
    pub fn sub(&mut self, p: Point, d: i32) {
        self.device(
            p,
            &format!(
                "minecraft:comparator[facing={},mode=subtract,powered=false]",
                facing(-d)
            ),
            SOLID,
        );
    }
    #[track_caller]
    pub fn wall(&mut self, p: Point, d: i32) {
        self.put(
            p,
            &format!(
                "minecraft:redstone_wall_torch[facing={},lit=true]",
                facing(d)
            ),
        );
    }
    pub fn input(&mut self, x: i32, h: i32, n: i32, name: &str) {
        let mut pins = Vec::new();
        for i in 0..n {
            let p = (x, h + 2 * i, 0);
            self.device(
                p,
                "minecraft:lever[face=floor,facing=south,powered=false]",
                SOLID,
            );
            pins.push(p);
        }
        self.0.inputs.insert(name.into(), pins);
    }
    // Route n blocks in t redstone ticks, ending on a repeater. Prefer
    // concrete between repeaters to save the floor under a dust cell.
    // The leading cell can also be concrete if powered directly.
    #[track_caller]
    pub fn run(&mut self, p: Point, d: i32, n: i32, t: i32) {
        assert!(t > 0 && t <= 4 * n, "{p:?} n={n}, t={t}");
        let gaps = (t - 1).min((n - 1) / 2).min(n - (t + 3) / 4);
        let stations = (gaps + 1).max((t + 3) / 4);
        let mut k = n - gaps - stations;
        let driver = self.0.blocks.get(&step(p, d, -1));
        let strong = driver.is_some_and(|s| {
            (s.contains("repeater[") || s.contains("comparator["))
                && s.contains(&format!("facing={}", facing(-d)))
        });
        for j in 0..k {
            if j == 0 && strong {
                self.put(p, SOLID);
            } else {
                self.dust(step(p, d, j));
            }
        }
        for j in 0..stations {
            self.rep(step(p, d, k), d, (j + 1) * t / stations - j * t / stations);
            k += 1;
            if j < gaps {
                self.put(step(p, d, k), SOLID);
                k += 1;
            }
        }
    }
    // A single control bit for the sign extension lane. Only the top
    // needs a tap, so each 14-step section simply hands off to the next.
    pub fn lift(&mut self, base: Point, end: i32, path: [(i32, i32); 5]) {
        let mut p = base;
        for h in base.1..=end {
            p.1 = h;
            let k = h - base.1;
            let (forward, side) = path[((k - 1).max(0) / 14) as usize];
            if k % 2 == 1 {
                self.glass(step(p, side, 1));
                continue;
            }
            self.glass(p);
            if h == end || (k != 0 && k % 14 == 0) {
                self.rep(step(p, forward, 1), forward, 1);
                if h != end {
                    p = step(p, forward, 2);
                    self.glass(p);
                }
            }
        }
    }

    // A tapped broadcast uses five sections in three columns. Each path
    // pair sets the repeater direction and the side for odd glass steps.
    // 'loss' reserves part of the first 14-step span for the feed wire.
    // Skip unused lower taps while retaining the section handoffs.
    pub fn tower(&mut self, base: Point, end: i32, path: [(i32, i32); 3], lo: i32, loss: i32) {
        let middle = step(base, path[0].0, 2);
        let last = step(middle, path[1].0, 2);
        for h in base.1..=end {
            let k = h - base.1 + loss;
            let group = ((k - 1).max(0) / 14) as usize;
            let start = [0, 1, 2, 1, 2][group];
            let at = |p: Point| (p.0, h, p.2);
            let mut p = at([base, middle, last][start]);
            if k % 2 == 1 {
                self.glass(step(p, path[start].1, 1));
                continue;
            }
            self.glass(p);
            // Return from the last column to the middle after section 3.
            if k == 42 {
                self.rep(step(p, path[1].0, -1), -path[1].0, 1);
                self.glass(at(middle));
            }
            for (j, &(d, _)) in path.iter().enumerate().skip(start) {
                let split = k > 0 && k % 14 == 0 && group != 2 && group < 4 && j == start;
                if h < lo && !split {
                    break;
                }
                // All taps arrive after five ticks including earlier handoffs.
                let delay = if j == 2 && group <= 2 { 3 } else { 1 };
                self.rep(step(p, d, 1), d, delay);
                if j < 2 {
                    p = step(p, d, 2);
                    if split {
                        self.glass(p);
                    } else {
                        self.put(p, SOLID);
                    }
                }
            }
        }
    }
}
