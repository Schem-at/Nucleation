//! Two-block vertical buses. Each live Lane records the final occupied Z,
//! the set of wired bits, and arrival in redstone ticks from the levers.
use crate::{BuiltTile, Point};
pub(crate) type Track = usize;
pub(crate) const ALL: u64 = 0xffff_ffff;
pub(crate) const MSB: u64 = 1 << 31;
pub(crate) const SOLID: &str = "minecraft:light_blue_concrete";
pub(crate) const GLASS: &str = "minecraft:glass";
pub(crate) const DUST: &str =
    "minecraft:redstone_wire[east=side,north=side,power=0,south=side,west=side]";
pub(crate) fn x(i: Track) -> i32 {
    4 * i as i32
}
pub(crate) fn y(b: u32) -> i32 {
    1 + 2 * b as i32
}
// First gap allows a four-block tap before the lane. Subsequent
// gaps can use all 15 dust cells between repeater stations.
pub(crate) fn stations(n: i32) -> i32 {
    1 + (n + 4) / 16
}
pub(crate) fn bits(mask: u64) -> impl Iterator<Item = u32> {
    (0..48).filter(move |b| mask & (1 << b) != 0)
}

#[derive(Default, Copy, Clone, Debug)]
pub(crate) struct Lane {
    pub z: i32,
    pub t: i32,
    pub mask: u64,
}
pub(crate) struct Board {
    pub tile: BuiltTile,
    pub lanes: [Lane; 40],
}

impl Default for Board {
    fn default() -> Self {
        Self {
            tile: BuiltTile::default(),
            lanes: [Lane::default(); 40],
        }
    }
}

impl Board {
    pub fn side_rep(&mut self, p: Point, dx: i32, delay: i32) {
        let face = if dx > 0 { "west" } else { "east" };
        self.device(
            p,
            &format!("minecraft:repeater[delay={delay},facing={face},locked=false,powered=false]"),
            SOLID,
        );
    }

    pub fn sub(&mut self, p: Point) {
        self.device(
            p,
            "minecraft:comparator[facing=north,mode=subtract,powered=false]",
            SOLID,
        );
    }
    pub fn wall(&mut self, p: Point) {
        self.put(p, "minecraft:redstone_wall_torch[facing=south,lit=true]");
    }

    pub fn set(&mut self, i: Track, z: i32, t: i32, mask: u64) {
        self.lanes[i] = Lane { z, t, mask };
    }
    pub fn clear(&mut self, i: Track, z: i32) {
        self.set(i, z, 0, 0);
    }
    // Find the earliest launch at which each input can be delayed by
    // 1..4 redstone ticks per repeater, including its local gate offset.
    pub fn align(&self, tracks: &[(Track, i32)], gap: i32) -> (i32, i32) {
        let mut z = tracks.iter().map(|&(i, _)| self.lanes[i].z).max().unwrap() + gap;
        loop {
            let t = tracks
                .iter()
                .map(|&(i, offset)| {
                    let l = self.lanes[i];
                    l.t + offset + stations(z - 1 - l.z)
                })
                .max()
                .unwrap();
            if tracks.iter().all(|&(i, offset)| {
                let l = self.lanes[i];
                t - offset - l.t <= 4 * (z - 1 - l.z)
            }) {
                return (z, t);
            }
            z += 1;
        }
    }

    pub fn put(&mut self, p: Point, s: &str) {
        assert!(p.0 >= 0 && p.1 >= 0 && p.2 >= 0);
        if let Some(old) = self.tile.blocks.insert(p, s.into()) {
            panic!("collision {p:?} {old} vs {s}");
        }
        let d = &mut self.tile.dims;
        *d = (d.0.max(p.0 + 1), d.1.max(p.1 + 1), d.2.max(p.2 + 1));
    }
    pub fn device(&mut self, (x, y, z): Point, s: &str, floor: &str) {
        self.put((x, y - 1, z), floor);
        self.put((x, y, z), s);
    }
    pub fn dust(&mut self, p: Point) {
        self.device(p, DUST, SOLID);
    }
    pub fn rep(&mut self, p: Point, delay: i32) {
        assert!((1..=4).contains(&delay));
        self.device(
            p,
            &format!("minecraft:repeater[delay={delay},facing=north,locked=false,powered=false]"),
            SOLID,
        );
    }
    pub fn input(&mut self, i: Track, name: &str, mask: u64) {
        let mut pins = Vec::new();
        for b in bits(mask) {
            let p = (x(i), y(b), 0);
            self.device(
                p,
                "minecraft:lever[face=floor,facing=south,powered=false]",
                SOLID,
            );
            pins.push(p);
        }
        self.tile.inputs.insert(name.into(), pins);
        self.lanes[i] = Lane {
            mask,
            ..Lane::default()
        };
    }

    // Split the delay evenly and shorten the first span for the incoming tap.
    pub fn drive(&mut self, i: Track, b: u32, end: i32, time: i32) {
        let l = self.lanes[i];
        let n = end - l.z;
        let dt = time - l.t;
        let count = stations(n).max((dt + 3) / 4);
        assert!(
            l.mask & (1 << b) != 0 && count <= n && count <= dt && dt > 0,
            "track {i} bit {b} from {l:?} to z={end} t={time}"
        );
        let mut prev = l.z;
        for j in 1..=count {
            let r = l.z + (j * n / count).min(11 + 16 * (j - 1));
            assert!(r - prev <= 16);
            for z in prev + 1..r {
                self.dust((x(i), y(b), z));
            }
            self.rep((x(i), y(b), r), j * dt / count - (j - 1) * dt / count);
            prev = r;
        }
    }

    pub fn drop_lane(&mut self, i: Track) {
        self.lanes[i].mask = 0;
    }

    pub fn invert(&mut self, i: Track) {
        let l = self.lanes[i];
        for b in bits(l.mask) {
            self.dust((x(i), y(b), l.z + 1));
            self.put((x(i), y(b), l.z + 2), SOLID);
            self.wall((x(i), y(b), l.z + 3));
            self.dust((x(i), y(b), l.z + 4));
        }
        self.lanes[i] = Lane {
            z: l.z + 4,
            t: l.t + 1,
            ..l
        };
    }

    // OR a selected set of bits into another track. At intermediate
    // crossings an X repeater stands ON the strongly powered Z block.
    // Only the end stairs change parity. The glass cap allows the wanted
    // step while the solid upper support cuts the opposite diagonal.
    pub fn send(&mut self, src: Track, dst: Track, mask: u64) {
        assert!(src != dst && mask != 0 && self.lanes[src].mask & mask == mask);
        let range = src.min(dst)..=src.max(dst);
        // Empty tracks can be spanned by dust. Keep the final station
        // four blocks from the merge to leave at least 12 ss there.
        let distance = src.abs_diff(dst);
        let mut boosters = Vec::new();
        let mut last = 0;
        for k in 1..distance {
            let i = if src < dst { src + k } else { src - k };
            if self.lanes[i].mask != 0 || k - last == 3 || k + 1 == distance {
                boosters.push(4 * k as i32);
                last = k;
            }
        }
        let hops = boosters.len() as i32;
        let mut z = range.clone().map(|i| self.lanes[i].z).max().unwrap() + 2;
        let (ts, td) = loop {
            let first = |l: Lane| l.t + stations(z - 1 - l.z);
            let a = self.lanes[src];
            let d = self.lanes[dst];
            let t = if d.mask == 0 {
                first(a)
            } else {
                first(a).max(first(d) - hops)
            };
            if t - a.t <= 4 * (z - 1 - a.z) && (d.mask == 0 || t + hops - d.t <= 4 * (z - 1 - d.z))
            {
                break (t, t + hops);
            }
            z += 1;
        };
        for i in range {
            let l = self.lanes[i];
            let t = if i == src {
                ts
            } else if i == dst {
                td
            } else {
                l.t + stations(z - 1 - l.z)
            };
            let out = if i == dst { l.mask | mask } else { l.mask };
            for b in bits(out) {
                if l.mask & (1 << b) != 0 {
                    self.drive(i, b, z - 1, t);
                }
                let p = (x(i), y(b), z);
                if i == dst {
                    self.dust(p)
                } else {
                    self.put(p, SOLID)
                }
            }
            self.lanes[i] = Lane { z, t, mask: out };
        }
        // Adjacent tracks have no X repeater. Follow the launch block
        // with dust, which ignores weak power coming from the receiver.
        if distance == 1 {
            for b in bits(self.lanes[src].mask) {
                self.dust((x(src), y(b), z + 1));
            }
            self.lanes[src].z += 1;
        }
        self.bridge(src, dst, z, mask, &boosters);
    }
    pub fn bridge(&mut self, src: Track, dst: Track, z: i32, mask: u64, boosters: &[i32]) {
        let dx = (x(dst) - x(src)).signum();
        let facing = if dx > 0 { "west" } else { "east" };
        let r = format!("minecraft:repeater[delay=1,facing={facing},locked=false,powered=false]");
        for b in bits(mask) {
            let n = (x(dst) - x(src)).abs();
            for k in 1..n {
                let xx = x(src) + k * dx;
                if k == 1 || k == n - 1 {
                    self.device((xx, y(b), z), DUST, GLASS);
                } else if boosters.contains(&k) {
                    if !self.tile.blocks.contains_key(&(xx, y(b), z)) {
                        self.put((xx, y(b), z), SOLID);
                    }
                    self.put((xx, y(b) + 1, z), &r);
                } else {
                    self.dust((xx, y(b) + 1, z));
                }
            }
        }
    }
    pub fn copy(&mut self, s: Track, d: Track) {
        assert_eq!(self.lanes[d].mask, 0, "busy track {d}");
        self.send(s, d, self.lanes[s].mask);
    }
    pub fn or(&mut self, s: Track, d: Track) {
        self.send(s, d, self.lanes[s].mask);
    }
    pub fn finish(mut self, outputs: [(Track, &str); 3]) -> BuiltTile {
        let mut z = self.lanes.iter().map(|l| l.z).max().unwrap() + 3;
        let time = loop {
            let t = outputs
                .iter()
                .map(|&(i, _)| {
                    let l = self.lanes[i];
                    l.t + stations(z - l.z)
                })
                .max()
                .unwrap();
            if outputs
                .iter()
                .all(|&(i, _)| t - self.lanes[i].t <= 4 * (z - self.lanes[i].z))
            {
                break t;
            }
            z += 1;
        };
        for (i, name) in outputs {
            let mut pins = Vec::new();
            for b in bits(self.lanes[i].mask) {
                self.drive(i, b, z, time);
                pins.push((x(i), y(b), z));
            }
            self.tile.outputs.insert(name.into(), pins);
        }
        self.tile.name = "Astra RV32I ALU".into();
        self.tile.latency_gt = 2 * time as u32;
        self.tile
    }
}
