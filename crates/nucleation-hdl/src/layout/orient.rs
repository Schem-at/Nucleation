//! Minimise pin-to-pin runs by turning gates in their reserved boxes.
//! A flip changes both the physical ports and the facings of their devices.
use super::{offset, place::Cell, Point};

#[derive(Clone, Copy, Debug)]
pub(super) struct Frame {
    pub origin: Point,
    pub forward: Point,
    pub side: Point,
}
impl Frame {
    pub fn along(self, (x, y, z): Point) -> Point {
        (
            self.forward.0 * x + self.side.0 * z,
            y,
            self.forward.2 * x + self.side.2 * z,
        )
    }
    pub fn at(self, p: Point) -> Point {
        offset(self.origin, self.along(p))
    }
    pub fn state(self, state: &str) -> String {
        let Some((prefix, tail)) = state.split_once("facing=") else {
            return state.to_owned();
        };
        let end = tail.find([',', ']']).unwrap_or(tail.len());
        let dir = match &tail[..end] {
            "west" => (-1, 0, 0),
            "east" => (1, 0, 0),
            "north" => (0, 0, -1),
            "south" => (0, 0, 1),
            _ => return state.to_owned(),
        };
        let facing = match self.along(dir) {
            (-1, 0, 0) => "west",
            (1, 0, 0) => "east",
            (0, 0, -1) => "north",
            _ => "south",
        };
        format!("{prefix}facing={facing}{}", &tail[end..])
    }
}

impl Cell {
    pub(super) fn frame(&self, lo: Point, i: usize) -> Frame {
        let u = if i & 1 == 0 { 1 } else { -1 };
        let v = if i & 2 == 0 { 1 } else { -1 };
        let (forward, side) = if i < 4 {
            ((u, 0, 0), (0, 0, v))
        } else {
            ((0, 0, u), (v, 0, 0))
        };
        let mut f = Frame {
            origin: lo,
            forward,
            side,
        };
        f.origin = f.at((
            if u > 0 { 1 } else { -self.output.0 },
            0,
            if v > 0 { 0 } else { -self.span.2 },
        ));
        f
    }
    pub fn input(&self, i: usize) -> Point {
        // The paired selector exposes both levels and one address
        // input on the opposite face.
        if self.halves.is_some() {
            return if i == 6 {
                (1, 0, 2)
            } else {
                (-1, (i / 3) as i32, (i % 3) as i32)
            };
        }
        (-1, 0, self.pitch * i as i32)
    }
}

pub(super) fn orient(
    cells: &[Cell],
    pos: &[Point],
    pins: &[Point],
    edges: &[(usize, usize)],
    rotate: bool,
) -> Vec<Frame> {
    // Edge order is the BLIF argument order at each sink.
    let p = pins.len();
    let mut fanin = vec![0; cells.len()];
    let mut links = vec![Vec::new(); cells.len()];
    for &(u, v) in edges {
        let out = if u >= p {
            cells[u - p].output
        } else {
            (0, 0, 0)
        };
        let input = if v >= p {
            let i = v - p;
            let point = cells[i].input(fanin[i]);
            fanin[i] += 1;
            links[i].push((point, u, out));
            point
        } else {
            (0, 0, 0)
        };
        if u >= p {
            links[u - p].push((out, v, input));
        }
    }
    let mut frames: Vec<_> = cells
        .iter()
        .zip(pos)
        .map(|(c, &lo)| c.frame(lo, 0))
        .collect();
    if !rotate {
        return frames;
    }
    // Alternate forward/backward sweeps. Use the stair distance with
    // a horizontal tie break, preferring the shortest clear port runs.
    for pass in 0..4 {
        for j in 0..cells.len() {
            let i = if pass % 2 == 0 {
                j
            } else {
                cells.len() - 1 - j
            };
            let c = &cells[i];
            let choices = if c.pitch == 2 {
                1
            } else if c.span.0 <= 2 && c.span.2 <= c.span.0 {
                8
            } else {
                4
            };
            frames[i] = (0..choices)
                .map(|k| c.frame(pos[i], k))
                .min_by_key(|f| {
                    links[i]
                        .iter()
                        .map(|&(port, k, other)| {
                            let a = f.at(port);
                            let b = if k < p {
                                pins[k]
                            } else {
                                frames[k - p].at(other)
                            };
                            let flat = (a.0 - b.0).abs() + (a.2 - b.2).abs();
                            2 * flat.max((a.1 - b.1).abs()) + flat
                        })
                        .sum::<i32>()
                })
                .unwrap();
        }
    }
    frames
}
