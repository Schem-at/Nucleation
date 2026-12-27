//! Vertical bit slices. Track numbers are assigned by the datapath, not by
//! a gate placer. A horizontal crossing uses the *top* of the block driven
//! by the longitudinal repeater (see the ASTRA ALU crossing geometry).
use super::*;
pub type M = u64;
pub fn mask(n: i32) -> M {
    (1 << n) - 1
}
pub fn bits(m: M) -> impl Iterator<Item = i32> {
    (0..63).filter(move |i| m >> i & 1 != 0)
}
const N: usize = 128;
fn x(i: usize) -> i32 {
    i as i32 * 4
}
fn y(b: i32) -> i32 {
    b * 2
}
#[derive(Default, Copy, Clone, Debug)]
struct Lane {
    z: i32,
    m: M,
    rev: bool,
}
#[derive(Clone, Copy)]
enum Join {
    Or,
    Sub,
    Lock,
}
pub struct Board {
    pub seam: i32,
    pub t: BuiltTile,
    l: [Lane; N],
}
impl Board {
    pub fn new() -> Self {
        Self {
            seam: 0,
            t: BuiltTile::default(),
            l: [Lane::default(); N],
        }
    }
    pub fn resume(&mut self, i: usize, m: M, z: i32) {
        self.l[i] = Lane { m, z, rev: false }
    }
    pub fn z(&self, i: usize) -> i32 {
        self.l[i].z
    }
    pub fn m(&self, i: usize) -> M {
        self.l[i].m
    }
    pub fn free(&mut self, i: usize) {
        self.l[i].m = 0
    }
    pub fn input(&mut self, i: usize, m: M, name: &str) {
        assert_eq!(self.l[i].m, 0);
        for b in bits(m) {
            self.t.input(name, (x(i), y(b), 0))
        }
        self.l[i] = Lane {
            z: 0,
            m,
            rev: false,
        }
    }
    pub fn along(&mut self, i: usize, b: i32, start: i32, end: i32) {
        let dir = (end - start).signum();
        let mut j = start;
        while j != end {
            j += dir;
            if j == end || (j - start).abs() % 12 == 9 {
                self.t
                    .rep((x(i), y(b), j), if dir > 0 { "north" } else { "south" })
            } else {
                self.t.wire((x(i), y(b), j))
            }
        }
    }
    pub fn stretch(&mut self, i: usize, z: i32) {
        let l = self.l[i];
        assert!(z >= l.z);
        for b in bits(l.m) {
            self.along(i, b, l.z, z)
        }
        self.l[i].z = z;
    }
    pub fn output(&mut self, i: usize, m: M, name: &str) {
        let z = self.z(i) + 1;
        self.stretch(i, z);
        assert_eq!(self.m(i) & m, m);
        let pins = bits(m).map(|b| (x(i), y(b), z)).collect();
        self.t.outputs.insert(name.into(), pins);
    }
    pub fn inv(&mut self, i: usize) {
        self.flip(i, self.m(i))
    }
    pub fn flip(&mut self, i: usize, m: M) {
        let z = self.z(i) + 1;
        for b in bits(self.m(i)) {
            let (a, h) = (x(i), y(b));
            self.t.rep((a, h, z), "north");
            if m >> b & 1 == 1 {
                self.t.put((a, h, z + 1), ROCK);
                self.t.inv((a, h, z + 2), "south")
            } else {
                self.t.wire((a, h, z + 1));
                self.t.rep((a, h, z + 2), "north")
            }
        }
        self.l[i].z += 3;
    }
    pub fn tap(&mut self, s: usize, d: usize, m: M) {
        self.join(s, d, m, Join::Or)
    }
    pub fn or(&mut self, s: usize, d: usize) {
        self.tap(s, d, self.m(s))
    }
    pub fn mov(&mut self, s: usize, d: usize) {
        self.or(s, d);
        self.free(s)
    }
    pub fn copy(&mut self, s: usize, d: usize) {
        assert_eq!(self.m(d), 0, "live lane {d}");
        self.or(s, d)
    }
    pub fn sub(&mut self, s: usize, d: usize) {
        self.join(s, d, self.m(d), Join::Sub)
    }
    pub fn lock(&mut self, s: usize, d: usize) {
        self.join(s, d, self.m(d), Join::Lock)
    }
    fn join(&mut self, s: usize, d: usize, m: M, kind: Join) {
        assert_ne!(s, d);
        assert_eq!(self.m(s) & m, m, "source {s} destination {d}");
        let range = s.min(d)..=s.max(d);
        let z = range
            .clone()
            .map(|i| self.z(i) + if self.l[i].rev { 3 } else { 2 })
            .max()
            .unwrap();
        let dx = (x(d) - x(s)).signum();
        let f = if dx > 0 { "west" } else { "east" };
        let n = (x(d) - x(s)).abs();
        for i in range.clone() {
            let l = self.l[i];
            let a = x(i);
            if l.rev {
                for b in bits(l.m) {
                    if i != d {
                        self.along(i, b, z, l.z + 1);
                        self.t.put((a, y(b), z), ROCK);
                    } else {
                        self.along(i, b, z, l.z + 1);
                        self.t.wire((a, y(b), z));
                    }
                }
                self.l[i].z = z;
                continue;
            }
            self.stretch(i, z - 1);
            let out = if i == d { l.m | m } else { l.m };
            for b in bits(out) {
                let p = (a, y(b), z);
                if i == d && m >> b & 1 == 1 {
                    match kind {
                        Join::Or => self.t.wire(p),
                        Join::Sub => self.t.floor(
                            p,
                            "minecraft:comparator[facing=north,mode=subtract,powered=false]",
                        ),
                        Join::Lock => self.t.floor(
                            p,
                            "minecraft:repeater[delay=1,facing=north,locked=true,powered=false]",
                        ),
                    }
                } else {
                    self.t.put(p, ROCK)
                }
                if i == s {
                    self.t.wire((a, y(b), z + 1))
                }
            }
            self.l[i] = Lane {
                z: z + i32::from(i == s),
                m: out,
                rev: false,
            };
        }
        let side = !matches!(kind, Join::Or);
        for b in bits(m) {
            let h = y(b);
            let mut last = 0;
            for k in 1..n {
                let a = x(s) + dx * k;
                if side && k == n - 1 {
                    let state = if matches!(kind, Join::Lock) {
                        format!("minecraft:repeater[delay=1,facing={f},locked=false,powered=true]")
                    } else {
                        repeater(f)
                    };
                    self.t.floor((a, h, z), state);
                } else if k == 1 || k == n - 1 || side && (k == n - 2 || n == 4) {
                    self.t.wire((a, h, z));
                } else {
                    // A powered block above the crossover can also feed dust.
                    // Isolate both adjacent slices with a horizontal diode.
                    let boost = k % 4 == 0
                        && (self.m((a / 4) as usize) >> b & 3 != 0 || k - last == 12 || k == n - 4);
                    if !self.t.blocks.contains_key(&(a, h, z)) {
                        self.t.put((a, h, z), ROCK);
                    }
                    self.t.put(
                        (a, h + 1, z),
                        if boost {
                            last = k;
                            repeater(f)
                        } else {
                            DUST.to_owned()
                        },
                    );
                }
            }
        }
    }
    pub fn shift(&mut self, i: usize, delta: i32) {
        if delta == 0 {
            return;
        }
        let l = self.l[i];
        let dir = delta.signum();
        let steps = delta.abs() * 2;
        if l.m.count_ones() == 1 {
            let b = l.m.trailing_zeros() as i32;
            let a = x(i);
            let mut z = l.z + 1;
            self.t.rep((a, y(b), z), "north");
            for k in 0..=steps {
                z += 1;
                let h = y(b) + k * dir;
                self.t
                    .put((a, h - 1, z), if dir > 0 { GLASS } else { ROCK });
                self.t.put((a, h, z), DUST);
                if k > 0 && k % 12 == 0 && k < steps {
                    z += 1;
                    self.t.rep((a, h, z), "north");
                    z += 1;
                    self.t
                        .put((a, h - 1, z), if dir > 0 { GLASS } else { ROCK });
                    self.t.put((a, h, z), DUST);
                }
            }
            self.t.rep((a, y(b + delta), z + 1), "north");
            self.l[i].z = z + 1;
            self.l[i].m = 1 << (b + delta);
            return;
        }
        let a = x(i);
        let mut end = 0;
        let mut m = 0;
        for b in bits(l.m) {
            if !(0..63).contains(&(b + delta)) {
                continue;
            }
            let mut z = l.z + 1;
            self.t.rep((a, y(b), z), "north");
            for j in 0..steps {
                let h = y(b) + j * dir;
                if j > 0 && j % 6 == 0 {
                    z += 1;
                    self.t.rep((a, h, z), "north")
                }
                for k in 0..2 {
                    z += 1;
                    let level = h + k * dir;
                    self.t.put(
                        (a, level - 1, z),
                        if (k == 0) == (dir > 0) { GLASS } else { ROCK },
                    );
                    self.t.put((a, level, z), DUST);
                }
            }
            self.t.rep((a, y(b + delta), z + 1), "north");
            end = z + 1;
            m |= 1 << (b + delta);
        }
        assert_ne!(m, 0);
        self.l[i].z = end;
        self.l[i].m = m;
    }
    pub fn extend(&mut self, i: usize, m: M) {
        for b in bits(m & !self.m(i)) {
            self.t.rep((x(i), y(b), self.z(i) + 1), "north")
        }
        self.stretch(i, self.z(i) + 1);
        self.l[i].m = m;
    }
    // Segments of seven vertical steps with regeneration at the shared bit.
    pub fn up(&mut self, i: usize, lo: i32, hi: i32, broadcast: bool) {
        let l = self.l[i];
        assert!(l.m >> lo & 1 != 0);
        let a = x(i);
        let end = l.z + 4 + 2 * ((hi - lo - 1).max(0) / 7);
        for b in lo..=hi {
            let h = y(b);
            let z = l.z + 2 + 2 * ((b - lo - 1).max(0) / 7);
            if l.m >> b & 1 != 0 {
                self.along(i, b, l.z, z - 1);
            }
            self.t.wire((a, h, z));
            if b > lo {
                self.t.wire((a + 1, h - 1, z))
            }
            if b > lo && b < hi && (b - lo) % 7 == 0 {
                self.t.rep((a, h, z + 1), "north");
                self.t.wire((a, h, z + 2));
                if broadcast {
                    self.along(i, b, z + 2, end)
                }
            } else if broadcast || b == hi {
                self.t.rep((a, h, z + 1), "north");
                self.along(i, b, z + 1, end)
            }
        }
        self.l[i].z = end;
        self.l[i].m = if broadcast {
            mask(hi + 1) & !mask(lo)
        } else {
            1 << hi
        };
    }
    pub fn spread(&mut self, i: usize, n: i32) {
        self.up(i, 0, n - 1, true)
    }
    pub fn reduce(&mut self, i: usize, n: i32) {
        self.up(i, 0, n - 1, false);
        self.shift(i, 1 - n)
    }
    // Generate and cancel are disjoint. At the subtractor the strongest (nearest)
    // event determines the carry. A restored carry seeds the following group.
    pub fn carry(&mut self, i: usize, n: i32) {
        let a = x(i);
        let start = self.z(i).max(self.z(i + 1)) + 4;
        let end = start + 4 + 3 * ((n - 2) / 7);
        for b in 0..n {
            let h = y(b);
            let z = start + 3 * ((b - 1).max(0) / 7);
            self.along(i, b, self.z(i), z - 1);
            self.along(i + 1, b, self.z(i + 1), z - 1);
            for (dx, dz) in [(4, 0), (4, 1), (3, 1)] {
                self.t.wire((a + dx, h, z + dz))
            }
            self.t.rep((a + 2, h, z + 1), "east");
            self.t.wire((a, h, z));
            self.t.wire((a + 1, h, z + 1));
            if b > 0 {
                self.t.wire((a - 1, h - 1, z));
                if (b - 1) % 7 != 0 || b == 1 {
                    self.t.wire((a + 1, h - 1, z + 2))
                }
            }
            self.t.floor(
                (a, h, z + 1),
                "minecraft:comparator[facing=north,mode=subtract,powered=false]",
            );
            self.t.rep((a, h, z + 2), "north");
            self.t.wire((a, h, z + 3));
            self.along(i, b, z + 3, end);
        }
        self.l[i].z = end;
        self.l[i + 1].z = end;
        self.free(i + 1);
    }
}
impl Board {
    pub fn xor(&mut self, a: usize, b: usize, t: usize) {
        self.copy(a, t);
        self.sub(b, a);
        self.sub(t, b);
        self.free(t);
        self.mov(b, a);
    }
    // b and b+1 form a matched generate/cancel pair. a becomes the sum or difference.
    pub fn add(&mut self, a: usize, b: usize, t: usize, n: i32, minus: bool, flag: Option<usize>) {
        assert_eq!(self.m(b + 1), 0);
        if !minus {
            self.inv(a)
        }
        self.copy(a, b + 1);
        self.sub(b, b + 1);
        self.sub(a, b);
        self.free(a);
        self.copy(b, a);
        self.or(b + 1, a);
        if !minus {
            self.inv(a)
        }
        self.carry(b, n);
        if let Some(f) = flag {
            self.tap(b, f, 1 << (n - 1));
        }
        self.shift(b, 1);
        self.extend(b, mask(n));
        self.xor(a, b, t);
    }
}
impl Board {
    // Reserve return paths before crossing them with any control word.
    pub fn reserve(&mut self, r: usize, m: M) {
        self.l[r].m = m;
        self.l[r].rev = true;
    }
    pub fn reg(&mut self, r: usize, q: usize, m: M, lock: usize) {
        assert_eq!(self.m(q), 0);
        self.l[r].m = m;
        self.l[r].rev = true;
        self.copy(r, q);
        self.lock(lock, q);
    }
    pub fn close(&mut self, d: usize, r: usize) {
        assert_eq!(self.m(d), self.m(r));
        assert!(self.l[r].rev);
        self.mov(d, r);
        self.free(r);
        self.l[r].rev = false;
    }
    pub fn cut(&mut self, i: usize, m: M) {
        assert_eq!(self.m(i) & m, m);
        self.l[i].m = m;
    }
    pub fn choose(&mut self, s: usize, a: usize, b: usize, tmp: usize) {
        self.sub(s, b);
        self.copy(s, tmp);
        self.inv(tmp);
        self.sub(tmp, a);
        self.free(tmp);
        self.mov(b, a)
    }
    // One rising edge opens the bank for a short pulse.
    pub fn clock(&mut self, clk: usize, tmp: usize, n: i32) {
        self.copy(clk, tmp);
        let z = self.z(tmp);
        for j in 1..=4 {
            self.t.rep((x(tmp), 0, z + j), "north")
        }
        self.l[tmp].z += 4;
        self.sub(tmp, clk);
        self.free(tmp);
        self.inv(clk);
        self.spread(clk, n);
    }
}
impl Board {
    // Slope through a half turn. The second leg is offset by half a track,
    // keeping it clear of every rung on the first leg.
    pub fn bend(&mut self, first: usize, last: usize) -> BuiltTile {
        let end = (first..=last).map(|i| self.z(i)).max().unwrap() + 2;
        let mut a = std::mem::take(&mut self.t);
        for i in first..=last {
            let l = self.l[i];
            let x = x(i);
            if l.m == 0 {
                self.l[i].z = 0;
                continue;
            }
            let mut ramp = Board::new();
            if l.rev {
                for b in bits(l.m) {
                    self.along(i, b, end, l.z + 1);
                    self.t.wire((x, y(b), end));
                }
                ramp.resume(i, l.m << 10, 0);
                ramp.shift(i, -10);
            } else {
                self.stretch(i, end);
                ramp.resume(i, l.m, 0);
                ramp.shift(i, 10);
            }
            let n = ramp.z(i);
            for ((a, h, z), s) in ramp.t.blocks {
                if l.rev {
                    self.t.put(
                        (a, h, end + n + 1 - z),
                        super::fold::mirrored(s, "north", "south"),
                    )
                } else {
                    self.t.put((a, h, end + z), s)
                }
            }
            for b in bits(l.m) {
                let h = y(b) + 20;
                for u in 0..=2 {
                    self.t.wire((x + u, h, end + n + 1))
                }
                let mut leg = Board::new();
                if l.rev {
                    leg.along(i, b, end - 1, end + n)
                } else {
                    leg.along(i, b, end + n + 1, end)
                }
                for ((x, h, z), s) in leg.t.blocks {
                    self.t.put((x + 2, h + 20, z), s)
                }
            }
            self.l[i].z = 0;
        }
        self.seam = end;
        for ((x, h, z), s) in std::mem::take(&mut self.t).blocks {
            a.put((x, h, z), s)
        }
        a
    }
}
impl Board {
    pub fn wait_signal(&mut self, i: usize, n: i32) {
        for b in bits(self.m(i)) {
            for j in 1..=n {
                self.t.floor(
                    (x(i), y(b), self.z(i) + j),
                    "minecraft:repeater[facing=north,delay=4,locked=false,powered=false]",
                )
            }
        }
        self.l[i].z += n;
    }
}
impl Board {
    pub fn upper_half(&mut self, i: usize) {
        let x = x(i);
        let base = self.z(i).max(self.z(i - 1)) + 2;
        let end = base + 32;
        for b in 0..16 {
            let z = base + 2 * b;
            self.along(i, b, self.z(i), z - 1);
            self.t.put((x, b * 2, z), ROCK);
            self.t.rep((x - 1, b * 2, z), "east");
            for h in 0..=32 {
                self.t
                    .put((x - 2, h + b * 2, z), if h % 2 == 0 { ROCK } else { TORCH })
            }
            self.t.rep((x - 3, 32 + b * 2, z), "east");
            self.t.wire((x - 4, 32 + b * 2, z));
            self.along(i - 1, b + 16, z, end);
            self.t.wire((x, b * 2, z + 1));
            self.along(i, b, z + 1, end);
        }
        self.resume(i - 1, 65535 << 16, end);
        self.resume(i, 65535, end)
    }
}
impl Board {
    pub fn blank(&mut self, d: usize, s: usize, name: &str, trim: i32) {
        let n = 64 - self.m(d).leading_zeros() as i32;
        self.spread(s, n);
        self.finish_bus(d, s, name, trim, 6);
    }
    // Compensate one repeater per seven glass steps and the fixed route
    // difference between parallel outputs. The tests sample both sides.
    pub fn finish_bus(&mut self, d: usize, s: usize, name: &str, trim: i32, stages: i32) {
        self.sub(s, d);
        let z = self.z(d);
        for b in bits(self.m(d)) {
            let mut delay = trim - (b - 1).max(0) / 7;
            for j in 1..=6 {
                if j > stages {
                    self.t.wire((x(d), y(b), z + j));
                    continue;
                }
                let extra = delay.clamp(0, 3);
                delay -= extra;
                self.t.floor(
                    (x(d), y(b), z + j),
                    format!(
                        "minecraft:repeater[delay={},facing=north,locked=false,powered=false]",
                        extra + 1
                    ),
                );
            }
            assert_eq!(delay, 0);
        }
        self.l[d].z += 6;
        self.output(d, self.m(d), name);
    }
}
