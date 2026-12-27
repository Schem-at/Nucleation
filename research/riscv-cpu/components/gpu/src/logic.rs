//! Feed-forward NAND arrays with a separate return plane for register inputs.
//! Every net is a physical wire. Node numbers exist only during placement.
use super::*;
use std::cell::RefCell;
pub type Bit = usize;
pub type Word = Vec<Bit>;
#[derive(Default)]
pub struct Logic {
    memo: RefCell<BTreeMap<Word, Bit>>,
    clock_bit: RefCell<Option<Bit>>,
    nodes: RefCell<Vec<Word>>,
    inputs: RefCell<Vec<(String, Word)>>,
    q: RefCell<Vec<Bit>>,
    d: RefCell<BTreeMap<Bit, Bit>>,
    outputs: RefCell<Vec<(String, Word, bool)>>,
}
impl Logic {
    pub fn phase(&self) -> Bit {
        *self
            .clock_bit
            .borrow_mut()
            .get_or_insert_with(|| self.alloc(vec![]))
    }
    fn alloc(&self, drivers: Word) -> Bit {
        let mut nodes = self.nodes.borrow_mut();
        let n = nodes.len();
        nodes.push(drivers);
        n
    }
    pub fn input(&self, name: &str, n: usize) -> Word {
        let v: Word = (0..n).map(|_| self.alloc(vec![])).collect();
        self.inputs.borrow_mut().push((name.into(), v.clone()));
        v
    }
    pub fn output(&self, name: &str, v: &[Bit]) {
        self.outputs.borrow_mut().push((
            name.into(),
            v.iter().map(|&s| self.not(s)).collect(),
            false,
        ))
    }
    pub fn strobed(&self, name: &str, v: &[Bit]) {
        self.outputs.borrow_mut().push((
            name.into(),
            v.iter()
                .map(|&a| {
                    if self.q.borrow().contains(&a) {
                        self.not(self.not(a))
                    } else {
                        a
                    }
                })
                .collect(),
            true,
        ))
    }
    pub fn reg(&self, n: usize) -> Word {
        let v: Word = (0..n).map(|_| self.alloc(vec![])).collect();
        self.q.borrow_mut().extend_from_slice(&v);
        v
    }
    pub fn next(&self, q: &[Bit], d: &[Bit]) {
        assert_eq!(q.len(), d.len());
        for (&r, &a) in q.iter().zip(d) {
            assert!(self.d.borrow_mut().insert(r, self.not(a)).is_none())
        }
    }
    pub fn nand(&self, a: &[Bit]) -> Bit {
        assert!(!a.is_empty());
        let mut k = a.to_vec();
        k.sort_unstable();
        k.dedup();
        if let Some(&s) = self.memo.borrow().get(&k) {
            return s;
        }
        let id = self.alloc(k.clone());
        self.memo.borrow_mut().insert(k, id);
        id
    }
    pub fn not(&self, a: Bit) -> Bit {
        self.nand(&[a])
    }
    pub fn and(&self, a: &[Bit]) -> Bit {
        self.not(self.nand(a))
    }
    pub fn or(&self, a: &[Bit]) -> Bit {
        self.nand(&a.iter().map(|&s| self.not(s)).collect::<Word>())
    }
    pub fn xor(&self, a: Bit, b: Bit) -> Bit {
        let g = self.nand(&[a, b]);
        self.nand(&[self.nand(&[a, g]), self.nand(&[b, g])])
    }
    pub fn mux(&self, s: Bit, a: &[Bit], b: &[Bit]) -> Word {
        assert_eq!(a.len(), b.len());
        let ns = self.not(s);
        a.iter()
            .zip(b)
            .map(|(&i, &j)| self.nand(&[self.nand(&[s, i]), self.nand(&[ns, j])]))
            .collect()
    }
    pub fn add(&self, a: &[Bit], b: &[Bit], mut c: Bit) -> (Word, Bit) {
        assert_eq!(a.len(), b.len());
        let v = a
            .iter()
            .zip(b)
            .map(|(&i, &j)| {
                let g = self.nand(&[i, j]);
                let p = self.nand(&[self.nand(&[i, g]), self.nand(&[j, g])]);
                let h = self.nand(&[p, c]);
                let s = self.nand(&[self.nand(&[p, h]), self.nand(&[c, h])]);
                c = self.nand(&[g, h]);
                s
            })
            .collect();
        (v, c)
    }
    pub fn invert(&self, v: &[Bit]) -> Word {
        v.iter().map(|&s| self.not(s)).collect()
    }
    pub fn build(self, name: &str) -> BuiltTile {
        let nodes = self.nodes.into_inner();
        let mut t = BuiltTile::default();
        let mut rails = vec![Rail::default(); nodes.len()];
        let q = self.q.into_inner();
        let mut z = 0;
        if !q.is_empty() {
            t.clock(q.len() as i32)
        }
        if let Some(id) = self.clock_bit.into_inner() {
            t.rep((-9, -3, -6), "west");
            for j in 0..3 {
                t.wire((-8 + j, -3 + j, -6))
            }
            rails[id] = Rail::new(-5, -6);
        }
        let read_enable = if name == "gpu_controller" {
            t.input("re", (-6, 0, -10));
            0
        } else {
            if q.is_empty() {
                t.input("clk", (-19, -3, -6))
            }
            for j in -10..=-7 {
                t.wire((-19, -3, j))
            }
            t.rep((-18, -3, -10), "west");
            for i in -17..=-9 {
                t.wire((i, (i + 14).min(0), -10))
            }
            t.rep((-8, 0, -10), "west");
            t.put((-7, 0, -10), ROCK);
            t.inv((-6, 0, -10), "east");
            3
        };
        let mask = rails.len();
        rails.push(Rail::new(-5, -10));
        for &id in &q {
            t.register(z);
            rails[id] = Rail::new(-5, z);
            z += 4;
        }

        for (key, bus) in self.inputs.into_inner() {
            let n = bus.len() as i32;
            let x0 = -4 * n - 10;
            for (i, id) in bus.into_iter().enumerate() {
                let b = i as i32;
                let pin = z + 2 * b;
                let turn = -6 - 4 * b;
                t.input(&key, (x0, 0, pin));
                for x in x0 + 1..turn {
                    if (x - turn).rem_euclid(12) == 10 {
                        t.rep((x, 0, pin), "west")
                    } else {
                        t.wire((x, 0, pin))
                    }
                }
                for j in pin..z + 4 * b {
                    if (j - pin) % 12 == 1 {
                        t.rep((turn, 0, j), "north")
                    } else {
                        t.wire((turn, 0, j))
                    }
                }
                rails[id] = Rail::new(turn, z + 4 * b);
            }
            z += 4 * n + 4;
        }
        let first = z;
        let mut depth = vec![0; nodes.len()];
        let mut last = vec![0; nodes.len()];
        let mut gates = vec![];
        for (id, src) in nodes.iter().enumerate() {
            if src.is_empty() {
                continue;
            }
            depth[id] = src.iter().map(|&s| depth[s]).max().unwrap() + 1;
            gates.push(id);
        }
        gates.sort_by_key(|&i| depth[i]);
        for (i, &id) in gates.iter().enumerate() {
            for &s in &nodes[id] {
                last[s] = i;
            }
        }
        let d = self.d.into_inner();
        let outputs = self.outputs.into_inner();
        for &id in d
            .values()
            .chain(outputs.iter().flat_map(|(_, bits, _)| bits))
        {
            last[id] = usize::MAX
        }
        let mut tracks: Vec<(usize, i32)> = vec![];
        let mut columns: Vec<Vec<(i32, i32)>> = vec![];
        for (i, &id) in gates.iter().enumerate() {
            let src = &nodes[id];
            let lo = src.iter().map(|&s| rails[s].z).min().unwrap();
            let hi = src.iter().map(|&s| rails[s].z).max().unwrap();
            let mut start = src
                .iter()
                .map(|&s| rails[s].start + 4)
                .max()
                .unwrap()
                .max(0);
            let mut choice = (i32::MAX, 0);
            for r in 0..=tracks.len() {
                let dest = first + r as i32 * 4;
                if dest >= lo && dest <= hi {
                    continue;
                }
                let (end, free) = tracks.get(r).copied().unwrap_or((0, 0));
                if r < tracks.len() && end >= i {
                    continue;
                }
                let cost = (lo - dest).max(dest - hi) + 2 * (free - start).max(0);
                if cost < choice.0 {
                    choice = (cost, r)
                }
            }
            let r = choice.1;
            let dest = first + r as i32 * 4;
            if r == tracks.len() {
                tracks.push((0, 0))
            }
            start = start.max(tracks[r].1);
            let mut col = ((start + 3) / 4) as usize;
            let range = (lo.min(dest), hi.max(dest) + 2);
            while col < columns.len()
                && columns[col]
                    .iter()
                    .any(|&(a, b)| a <= range.1 + 2 && range.0 <= b + 2)
            {
                col += 1
            }
            if col >= columns.len() {
                columns.resize_with(col + 1, Vec::new)
            }
            columns[col].push(range);
            let x = col as i32 * 4;
            for &s in src {
                if rails[s].z >= first {
                    tracks[((rails[s].z - first) / 4) as usize].1 =
                        x.max(tracks[((rails[s].z - first) / 4) as usize].1)
                }
            }
            t.gate(&mut rails, src, x, dest, 0);
            rails[id] = Rail::new(x + 3, dest);
            tracks[r] = (last[id], x + 8);
        }
        let mut x = columns.len() as i32 * 4 + 8;
        for &id in &q {
            if x % fold::WIDTH > fold::WIDTH - 12 {
                x += fold::WIDTH - x % fold::WIDTH
            }
            let row = rails[id].z;
            t.gate(&mut rails, &[d[&id]], x, row, -7);
            t.feedback(x + 10, row);
            x += 4;
        }
        let mut out_z = -12;
        if name == "gpu_controller" {
            x = x.max(16 * fold::WIDTH + 8)
        }
        let mut end = x
            + outputs
                .iter()
                .map(|(_, bits, _)| bits.len() as i32 * 4)
                .sum::<i32>()
            + 8;
        if name == "gpu_controller" {
            end = end.max(16 * fold::WIDTH + 68)
        }
        let budget = read_enable + 1 + (end + 10) / 12 + 24;

        for (key, bits, strobed) in outputs {
            let mut pins = vec![];
            for &id in &bits {
                if strobed {
                    t.gate(&mut rails, &[id, mask], x, out_z, 0)
                } else {
                    t.gate(&mut rails, &[id], x, out_z, 0)
                }
                t.rail(x + 3, end - 1, out_z);
                t.rep((end, 0, out_z), "west");
                if strobed {
                    // Count every repeater on the enable path, including the Z collector.
                    let spine = 1 + (0..x).filter(|i| i % 12 == 1).count() as i32;
                    let branch = (1..-8 - out_z).filter(|i| i % 12 == 1).count() as i32;
                    let tail = (x + 3..end).filter(|i| i % 12 == 1).count() as i32;
                    let mut delay = budget - (read_enable + spine + 1 + branch + tail + 2);
                    t.put((end + 1, 0, out_z), ROCK);
                    t.inv((end + 2, 0, out_z), "east");
                    for i in 0..8 {
                        let d = (delay - (7 - i)).clamp(1, 4);
                        delay -= d;
                        t.floor((end+3+i,0,out_z),format!("minecraft:repeater[delay={d},facing=west,locked=false,powered=false]"));
                    }
                    assert_eq!(delay, 0);
                    pins.push((end + 10, 0, out_z));
                } else {
                    pins.push((end, 0, out_z))
                }
                out_z -= 2;
                x += 4;
            }
            t.outputs.insert(key, pins);
            out_z -= 2;
        }
        for rail in rails {
            t.rail(rail.start, rail.end, rail.z)
        }
        t.finish(name, 2 * budget as u32)
    }
}
#[derive(Default, Clone, Copy)]
struct Rail {
    start: i32,
    end: i32,
    z: i32,
}
impl Rail {
    fn new(start: i32, z: i32) -> Self {
        Self {
            start,
            end: start,
            z,
        }
    }
}
impl BuiltTile {
    fn rail(&mut self, start: i32, end: i32, z: i32) {
        for x in start..=end {
            let boost = if x < 0 {
                x > start && (x - start) % 12 == 1
            } else {
                x % 12 == 1
            };
            if boost {
                self.rep((x, 0, z), "west")
            } else {
                self.wire((x, 0, z))
            }
        }
    }
    fn gate(&mut self, rails: &mut [Rail], src: &[Bit], x: i32, z: i32, target_y: i32) {
        let mut far = z;
        for &s in src {
            let rail = &mut rails[s];
            let j = rail.z;
            rail.end = rail.end.max(x);
            assert!(x >= rail.start);
            self.wire((x, 0, j + 1));
            self.put((x, 0, j + 2), ROCK);
            self.put((x, 1, j + 2), TORCH);
            self.put((x, 2, j + 2), ROCK);
            if (j + 2 - z).abs() > (far - z).abs() {
                far = j + 2
            }
        }
        self.put((x, 2, z), ROCK);
        for j in z.min(far)..=z.max(far) {
            if (j - z).abs() % 12 == 1 {
                self.rep((x, 3, j), if far > z { "south" } else { "north" })
            } else {
                self.wire((x, 3, j))
            }
        }
        for n in 1..3 - target_y {
            self.put((x + n, 2 - n, z), ROCK);
            self.wire((x + n, 3 - n, z));
        }
    }
    fn feedback(&mut self, x: i32, z: i32) {
        self.wire((x, -7, z));
        self.wire((x, -7, z + 1));
        for i in -34..=x {
            if (x - i) % 12 == 1 {
                self.rep((i, -7, z + 2), "east")
            } else {
                self.wire((i, -7, z + 2))
            }
        }
        self.wire((-34, -7, z + 1));
        self.wire((-34, -7, z));
        self.rep((-33, -7, z), "west");
        for i in 0..=7 {
            self.wire((-32 + i, -7 + i, z))
        }
        for i in -24..=-16 {
            if i == -23 {
                self.rep((i, 0, z), "west")
            } else {
                self.wire((i, 0, z))
            }
        }
    }
    fn register(&mut self, z: i32) {
        for x in -15..=-6 {
            if x == -14 || x == -8 {
                let slave = x == -8;
                self.floor(
                    (x, 0, z),
                    format!("minecraft:repeater[delay=1,facing=west,locked={slave},powered=false]"),
                );
                self.floor(
                    (x, 0, z + 1),
                    format!(
                        "minecraft:repeater[delay=1,facing=south,locked=false,powered={slave}]"
                    ),
                );
                self.wire((x - 1, -3, z + 2));
                self.put((x, -3, z + 2), ROCK);
                self.put(
                    (x, -2, z + 2),
                    if slave {
                        TORCH
                    } else {
                        "minecraft:redstone_torch[lit=false]"
                    },
                );
                self.put((x, -1, z + 2), ROCK);
                self.wire((x, 0, z + 2));
            } else {
                self.wire((x, 0, z))
            }
        }
    }
    fn clock(&mut self, n: i32) {
        self.input("clk", (-19, -3, -6));
        for x in -18..=-10 {
            self.wire((x, -3, -6))
        }
        for x in [-16, -10] {
            self.rep((x, -3, -5), "north");
            self.put((x, -3, -4), ROCK);
            if x == -16 {
                self.inv((x, -3, -3), "south")
            } else {
                self.rep((x, -3, -3), "north")
            }
            for j in -2..4 * n {
                if j % 12 == 7 {
                    self.rep((x, -3, j), "north")
                } else {
                    self.wire((x, -3, j))
                }
            }
        }
    }
}
