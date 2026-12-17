//! Fixed tracks in the example. A path is a list of bends, and a word
//! repeats that path on each bit layer. Straight portions get repeaters.
//! The board is discarded if construction detects an obstruction.
use nucleation_hdl::{
    hardware::Point,
    pla::{repeater, DUST, LEVER_OFF},
    HdlError, Tile,
};
pub const FLOOR: &str = "minecraft:light_gray_concrete";
pub const GLASS: &str = "minecraft:glass";
pub type WiringResult<T = ()> = Result<T, HdlError>;
pub fn err(msg: impl Into<String>) -> HdlError {
    HdlError::Layout(msg.into())
}
pub struct Board(pub Tile);
fn face(a: Point, b: Point) -> &'static str {
    match (b.0 - a.0, b.2 - a.2) {
        (1, 0) => "west",
        (-1, 0) => "east",
        (0, 1) => "north",
        (0, -1) => "south",
        _ => unreachable!(),
    }
}
// The ALU and lookup use directionless dust at placement. Only the
// directional components of these two tiles need their facing exchanged.
pub fn mirror(mut t: Tile, x: i32, z: i32) -> Tile {
    let map = |(a, y, b): Point| (a * x, y, b * z);
    let swap = |s: String, a: &str, b: &str| s.replace(a, "@@").replace(b, a).replace("@@", b);
    t.build.cells = t
        .build
        .cells
        .into_iter()
        .map(|(p, mut s)| {
            if x < 0 {
                s = swap(s, "facing=west", "facing=east");
            }
            if z < 0 {
                s = swap(s, "facing=north", "facing=south");
            }
            (map(p), s)
        })
        .collect();
    t.build.labels = t
        .build
        .labels
        .into_iter()
        .map(|(p, l)| (map(p), l))
        .collect();
    t.build.comparator_outputs = t
        .build
        .comparator_outputs
        .into_iter()
        .map(|(p, l)| (map(p), l))
        .collect();
    for p in t
        .inputs
        .values_mut()
        .chain(t.outputs.values_mut())
        .flatten()
    {
        *p = map(*p)
    }
    t
}
impl Board {
    pub fn put(&mut self, p: Point, b: &str) -> WiringResult {
        if let Some(s) = self.0.build.cells.insert(p, b.to_owned()) {
            return Err(err(format!("collision at {p:?} {s} vs {b}")));
        }
        Ok(())
    }
    pub fn on(&mut self, (x, y, z): Point, b: &str) -> WiringResult {
        self.put((x, y - 1, z), GLASS)?;
        self.put((x, y, z), b)
    }
    pub fn input(&mut self, name: &str, p: Point) -> WiringResult {
        self.on(p, LEVER_OFF)?;
        self.0.inputs.entry(name.to_owned()).or_default().push(p);
        Ok(())
    }
    pub fn rep(&mut self, p: Point, dir: &str) -> WiringResult {
        self.on(p, &repeater(dir))
    }
    pub fn replace(&mut self, p: Point, b: &str) -> WiringResult {
        let old = self
            .0
            .build
            .cells
            .remove(&p)
            .ok_or_else(|| err(format!("missing lever {p:?}")))?;
        if !old.starts_with("minecraft:lever") {
            return Err(err(format!("unexpected {old} at {p:?}")));
        }
        let (x, y, z) = p;
        self.0
            .build
            .cells
            .entry((x, y - 1, z))
            .or_insert_with(|| GLASS.to_owned());
        self.put(p, b)
    }
    // Run along rectilinear segments, with a ramp where the height changes.
    // Path includes the original contact. The source belongs to the caller.
    pub fn path(&mut self, name: &str, points: &[Point], first: bool, last: bool) -> WiringResult {
        self.path_with_span(name, points, first, last, 12)
    }

    pub fn path_with_span(
        &mut self,
        name: &str,
        points: &[Point],
        first: bool,
        last: bool,
        span: usize,
    ) -> WiringResult {
        let mut steps = vec![points[0]];
        for pair in points.windows(2) {
            let [(x, y, z), (a, b, c)] = [pair[0], pair[1]];
            let n = (x - a).abs() + (z - c).abs();
            if (x != a && z != c) || (b - y).abs() > n {
                return Err(err(format!("diagonal {name}: {pair:?}")));
            }
            for j in 1..=n {
                steps.push((
                    x + (a - x).signum() * j,
                    y + (b - y).signum() * j.min((b - y).abs()),
                    z + (c - z).signum() * j,
                ));
            }
        }
        let mut age = 0;
        for j in 1..steps.len() {
            let p = steps[j];
            let prev = steps[j - 1];
            let end = j + 1 == steps.len();
            let next = if end { p } else { steps[j + 1] };
            let straight = end || face(prev, p) == face(p, next);
            let flat = prev.1 == p.1 && next.1 == p.1;
            let drive = j == 1 && first || end && last;
            if drive && (!flat || !straight) {
                return Err(err(format!("no straight lead {name} {p:?}")));
            }
            let b = if drive || flat && straight && age >= span {
                age = 0;
                repeater(face(prev, p))
            } else {
                age += 1;
                if age > 15 {
                    return Err(err(format!("wire {name} too long at {p:?}")));
                }
                self.0.build.labels.insert(p, name.into());
                DUST.to_string()
            };
            if end
                && last
                && self
                    .0
                    .build
                    .cells
                    .get(&p)
                    .is_some_and(|s| s.starts_with("minecraft:lever"))
            {
                self.replace(p, &b)?;
            } else {
                let floor = if next.1 < p.1 { FLOOR } else { GLASS };
                self.put((p.0, p.1 - 1, p.2), floor)?;
                self.put(p, &b)?;
            }
        }
        Ok(())
    }
    pub fn bus(
        &mut self,
        name: &str,
        points: &[(i32, i32)],
        first: bool,
        last: bool,
    ) -> WiringResult {
        self.bus_with_span(name, points, first, last, 12)
    }

    // A diode at each end isolates both loads. Use the entire dust budget
    // between them. General routes leave room for bends and side taps.
    pub fn direct_bus(&mut self, name: &str, points: &[(i32, i32)]) -> WiringResult {
        self.bus_with_span(name, points, true, true, 15)
    }

    fn bus_with_span(
        &mut self,
        name: &str,
        points: &[(i32, i32)],
        first: bool,
        last: bool,
        span: usize,
    ) -> WiringResult {
        for bit in 0..8 {
            self.path_with_span(
                &format!("{name}[{bit}]"),
                &points
                    .iter()
                    .map(|&(x, z)| (x, bit * 2, z))
                    .collect::<Vec<_>>(),
                first,
                last,
                span,
            )?;
        }
        Ok(())
    }
}
impl Board {
    pub fn climb(
        &mut self,
        name: &str,
        x: i32,
        from: (i32, i32),
        to: (i32, i32),
        last: bool,
    ) -> WiringResult {
        let (mut y, mut z) = from;
        let (h, t) = to;
        let dir = (t - z).signum();
        if h < y {
            return Err(err("backward ramp"));
        }
        let mut points = vec![(x, y, z)];
        while y < h {
            let rise = (h - y).min(10);
            // One flat drive, one flat cell before each staircase.
            z += (if y == from.0 { 2 } else { 3 }) * dir;
            points.push((x, y, z));
            y += rise;
            z += rise * dir;
            points.push((x, y, z));
        }
        if (t - z) * dir < 2 {
            return Err(err(format!("short ramp {name} {x} {from:?} to {to:?}")));
        }
        points.push((x, h, t));
        self.path(name, &points, true, last)
    }
    pub fn riser(&mut self, (x, y, z): Point, dx: i32, dz: i32, height: i32) -> WiringResult {
        for j in 0..=height {
            self.on((x + dx * (j % 2), y + j, z + dz * (j % 2)), DUST)?;
        }
        Ok(())
    }
}
