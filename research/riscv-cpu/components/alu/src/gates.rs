use crate::layout::*;

impl Board {
    // The inner torches give !(a & b). Invert once and suppress both
    // outer paths on 11. Their wired OR is the sum bit.
    pub fn xor_pair(&mut self, i: Track, d: Track) {
        let (z, t) = self.align(&[(i, 0), (i + 1, 0)], 2);
        let mask = self.lanes[i].mask;
        assert_eq!(self.lanes[i + 1].mask, mask);
        for b in bits(mask) {
            let p = |u, v| (x(i) + u, y(b), z + v);
            for j in [0, 1] {
                self.drive(i + j, b, z - 1, t);
                let u = 4 * j as i32;
                self.put(p(u, 0), SOLID);
                self.rep(p(u, 1), 2);
                for v in 2..=3 {
                    self.dust(p(u, v));
                }
                self.sub(p(u, 4));
                self.rep(p(u, 5), 1);
            }
            self.put(
                p(1, 0),
                "minecraft:redstone_wall_torch[facing=east,lit=true]",
            );
            self.put(
                p(3, 0),
                "minecraft:redstone_wall_torch[facing=west,lit=true]",
            );
            for v in 0..3 {
                self.dust(p(2, v));
            }
            self.put(p(2, 3), SOLID);
            self.wall(p(2, 4));
            for u in [1, 3] {
                self.dust(p(u, 4));
            }
            for u in 0..=4 {
                self.dust(p(u, 6));
            }
        }
        self.clear(i, z + 6);
        self.clear(i + 1, z + 6);
        self.set(d, z + 6, t + 4, mask);
    }

    // Each pair is (data, disable). Equal indices mean an already selected
    // word. Subtract the travel time through the lateral repeaters from
    // each comparator's launch time so all terms arrive together.
    pub fn reduce(&mut self, terms: &[(Track, Track)], center: Track, boosters: &[i32]) {
        let cost = |a: i32| {
            boosters
                .iter()
                .filter(|&&p| p > a.min(x(center)) && p < a.max(x(center)))
                .count() as i32
        };
        let mut z = terms
            .iter()
            .map(|&(d, c)| self.lanes[d].z.max(self.lanes[c].z))
            .max()
            .unwrap()
            + 3;
        let t = loop {
            let mut lo = 0;
            let mut hi = i32::MAX;
            for &(d, c) in terms {
                if d == c {
                    let l = self.lanes[d];
                    let n = z + 1 - l.z;
                    lo = lo.max(l.t + stations(n) - 1 + cost(x(d)));
                    hi = hi.min(l.t + 4 * n - 1 + cost(x(d)));
                    continue;
                }
                for (i, extra) in [(d, 0), (c, 1)] {
                    let l = self.lanes[i];
                    let n = z - 1 - extra - l.z;
                    lo = lo.max(l.t + stations(n) + extra + cost(x(d)));
                    hi = hi.min(l.t + 4 * n + extra + cost(x(d)));
                }
            }
            if lo <= hi {
                break lo;
            }
            z += 1;
        };
        for &(d, c) in terms {
            let dx = (x(c) - x(d)).signum();
            let time = t - cost(x(d));
            assert_eq!(self.lanes[d].mask, self.lanes[c].mask);
            for b in bits(self.lanes[d].mask) {
                if d == c {
                    self.drive(d, b, z + 1, time + 1);
                    continue;
                }
                self.drive(d, b, z - 1, time);
                self.drive(c, b, z - 2, time - 1);
                self.dust((x(c), y(b), z - 1));
                for u in 2..=4 {
                    self.dust((x(d) + dx * u, y(b), z));
                }
                self.side_rep((x(d) + dx, y(b), z), -dx, 1);
                self.sub((x(d), y(b), z));
                self.put((x(d), y(b), z + 1), SOLID);
            }
        }
        for b in 0..32 {
            let first = terms
                .iter()
                .find(|&&(d, _)| self.lanes[d].mask & (1 << b) != 0)
                .unwrap()
                .0;
            for xx in x(first)..=x(terms.last().unwrap().0) {
                let p = (xx, y(b), z + 2);
                if boosters.contains(&xx) {
                    self.side_rep(p, (x(center) - xx).signum(), 1);
                } else {
                    self.dust(p);
                }
            }
        }
        for b in 0..32 {
            self.rep((x(center), y(b), z + 3), 1);
        }
        self.set(center, z + 3, t + 2, ALL);
    }
}
