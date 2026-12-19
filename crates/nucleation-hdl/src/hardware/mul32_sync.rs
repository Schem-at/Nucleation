//! Wave-pipelined variant of the folded tree. Times inside this module are
//! in redstone ticks. An edge passes through one delay unit per two game ticks.
use super::*;

impl FoldedMul32 {
    /// Build the phase-balanced implementation with the same logical ports.
    pub fn synchronized(self) -> Result<Hardware, HdlError> {
        Hardware::new(build_component()?, || generate(true))
    }
}

fn delay(t: &mut Tile, p: Point, rt: i32) {
    let s = t.build.cells.get_mut(&p).unwrap();
    assert!(
        (1..=2).contains(&rt) && s.contains("repeater"),
        "{p:?} {s} {rt}"
    );
    *s = s.replace("delay=1", &format!("delay={rt}"));
}

fn rep(t: &mut Tile, p: Point, from: &str, rt: i32) {
    assert!(
        t.build.cells[&p].contains("wire"),
        "{p:?} {}",
        t.build.cells[&p]
    );
    t.build.cells.insert(p, repeater(from));
    t.build.labels.remove(&p);
    delay(t, p, rt);
}

// Distribute delay over a sequence of eligible sites. Upgrade existing repeaters
// first, keeping individual delays short enough to pass a 6 gt pulse.
fn pad(t: &mut Tile, sites: &[(Point, &str)], mut rt: i32) {
    let mut need = sites
        .iter()
        .filter(|(p, _)| t.build.cells[p].contains("repeater"))
        .count() as i32;
    assert!(
        rt >= need && rt <= sites.len() as i32 * 2,
        "need {rt} min {need} at {sites:?}"
    );
    for existing in [true, false] {
        for &(p, d) in sites {
            if rt == 0 {
                return;
            }
            if t.build.cells[&p].contains("repeater") != existing {
                continue;
            }
            if existing {
                need -= 1;
            }
            let n = (rt - need).min(2);
            if existing {
                delay(t, p, n)
            } else {
                rep(t, p, d, n)
            }
            rt -= n;
        }
    }
}

fn frontend(t: &mut Tile, wide: bool) {
    for i in 0..if wide { 24 } else { 32 } {
        let y = 2 * i;
        // Two mandatory launch repeaters, plus one diagonal refresh every
        // other group. Both A taps meet the decoder at D + 6 + local/4.
        pad(
            t,
            &(1..=11).map(|x| ((x, y, 0), "west")).collect::<Vec<_>>(),
            5 + i / 4 - i % 2,
        );
        let g = i / 2;
        let end = if i % 2 == 0 {
            8 * g + 3
        } else if g == 15 {
            126
        } else {
            8 * g + 8
        };
        let sites = (2..end)
            .filter(|&z| z != 8 * g + 6)
            .map(|z| ((2, y, z), "north"))
            .collect::<Vec<_>>();
        let count = sites
            .iter()
            .filter(|(p, _)| t.build.cells[p].contains("repeater"))
            .count() as i32;
        delay(t, (1, y, 1), 2 + (g + 1) / 2 - count);
    }
    for g in 0..if wide { 13 } else { 16 } {
        let z = 8 * g;
        let l = 4 * g - 4;
        if g > 0 && g % 2 == 1 {
            rep(t, (5, l, z), "west", 1);
        }
        // D is the arrival of the three B inputs. Match sign with magnitude.
        if !wide || g < 12 {
            let sign = if g == 15 { 9 } else { 4 };
            pad(
                t,
                &(9..=18)
                    .map(|x| ((x, l, z + 6), "west"))
                    .collect::<Vec<_>>(),
                sign,
            );
            if g < 15 {
                delay(t, (20, l, z), 2);
                if g % 4 != 3 {
                    pad(
                        t,
                        &(26..=30)
                            .map(|x| ((x, l + 4, z), "west"))
                            .collect::<Vec<_>>(),
                        4,
                    );
                }
            }
        }
        for k in 2 * g..if wide { 48 } else { 32 } {
            let y = 2 * k;
            let i = k - 2 * g;
            let col = (i / 4) % 2;
            let x = 19 + 2 * col;
            if wide && i > 24 {
                rep(t, (28, y, z + 3), "west", 1);
                delay(t, (30, y, z + 3), 2);
                continue;
            }
            if !(wide && i == 24) {
                delay(t, (x, y, z + 1), 2);
            }
            for h in 0..=1.min(i) {
                if wide && ((g == 12 && h == 1) || i - h >= 24) {
                    continue;
                }
                let a = i - h;
                let extra = i / 4 - a / 4;
                if a % 2 == 0 {
                    delay(t, (16, y, z + 2 + h * 2), 1 + extra);
                } else {
                    delay(t, (17, y, z + 2 + h * 2), 2);
                    if extra > 0 {
                        rep(t, (18, y, z + 2 + h * 2), "west", 1);
                    }
                }
            }
            if wide && g == 12 {
                continue;
            }
            if g == 15 {
                if k == 30 {
                    pad(
                        t,
                        &[
                            ((30, y, z + 3), "west"),
                            ((28, y, z + 3), "west"),
                            ((29, y, z + 3), "west"),
                        ],
                        6,
                    );
                } else {
                    delay(t, (26, y, z + 5), 2);
                    rep(t, (25, y, z + 5), "west", 1);
                    // The final sign passes through the bit-30 correction gate.
                    // Hold the magnitude until that extra subtractor has fired.
                    rep(t, (23, y, z + 4), "west", 1);
                }
            } else if col == 1 {
                delay(t, (27, y, z + 1), 2);
            }
        }
    }
}

fn face(dx: i32, dz: i32) -> &'static str {
    match (dx, dz) {
        (1, 0) => "west",
        (-1, 0) => "east",
        (0, 1) => "north",
        (0, -1) => "south",
        _ => unreachable!(),
    }
}

// Walk one isolated digital route in reverse from its receiving repeater.
// Neither bends nor analog strips are legal repeater insertion sites.
fn route(t: &mut Tile, y: i32, src: Lane, dst: Lane, rt: i32) {
    use std::collections::{BTreeMap, VecDeque};
    let mut q = VecDeque::from([dst]);
    let mut prev = BTreeMap::from([(dst, dst)]);
    while let Some(p) = q.pop_front() {
        if p == src {
            break;
        }
        let s = &t.build.cells[&(p.0, y, p.1)];
        for (dx, dz) in [(1, 0), (0, 1), (-1, 0), (0, -1)] {
            let n = (p.0 - dx, p.1 - dz);
            if prev.contains_key(&n) {
                continue;
            }
            let Some(a) = t.build.cells.get(&(n.0, y, n.1)) else {
                continue;
            };
            let ok = |b: &str| {
                b.contains("wire") || (b.contains("repeater") && b.contains(face(dx, dz)))
            };
            if ok(s) && (n == src || ok(a)) {
                prev.insert(n, p);
                q.push_back(n);
            }
        }
    }
    assert!(prev.contains_key(&src), "no route {src:?}->{dst:?} y={y}");
    let mut p = src;
    let mut sites = vec![];
    while p != dst {
        let n = prev[&p];
        let u = prev[&n];
        if n == dst || (u.0 - p.0).abs() + (u.1 - p.1).abs() == 2 && (u.0 == p.0 || u.1 == p.1) {
            sites.push(((n.0, y, n.1), face(n.0 - p.0, n.1 - p.1)));
        }
        p = n;
    }
    if dst == (68, 33) {
        sites.pop();
        pad(t, &sites, rt - 1);
    } else {
        pad(t, &sites, rt);
    }
}

#[derive(Copy, Clone)]
struct Frame(i32, i32, i32);
impl Frame {
    fn at(self, x: i32, z: i32) -> Lane {
        match self.2 {
            0 => (self.0 + x, self.1 + z),
            d => (self.0 - d * z, self.1 + d * x),
        }
    }
    fn point(self, x: i32, y: i32, z: i32) -> Point {
        let (u, v) = self.at(x, z);
        (u, y, v)
    }
    fn dir(self) -> &'static str {
        if self.2 == 0 {
            "west"
        } else {
            face(0, self.2)
        }
    }
}

// The first XOR's generate term must meet the second XOR's generate
// term before the wired OR. Match the rear of each subtractor to its
// parity inhibit, then compensate the first carry by two redstone ticks.
fn full(b: &mut Builder, f: Frame, y: i32, second: bool) -> Result<(), HdlError> {
    if y == 2 * (b.width as i32 - 1) {
        return Ok(());
    }
    let (x, z, dz) = if second { (10, 9, -2) } else { (0, 0, 2) };
    for h in 0..2 {
        let x = x + 4 * h;
        let z = z + h * dz;
        let net = b.tile.build.labels[&f.point(x + 2, y, z)].clone();
        b.dust(f.point(x + 1, y, z), &net)?;
        rep(&mut b.tile, f.point(x + 2, y, z), f.dir(), 2);
    }
    rep(&mut b.tile, f.point(x + 6, y, z), f.dir(), 2);
    Ok(())
}

fn compressor(b: &mut Builder, f: Frame, q: Frame, k: i32, first: i32) -> Result<(), HdlError> {
    let y = 2 * k;
    full(b, f, y, false)?;
    full(b, q, y, true)?;
    if f.2 == 0 {
        delay(&mut b.tile, q.point(10, y, 5), 2);
    }
    if k > first {
        let stair = if k % 2 == 1 { 0 } else { 2 };
        let end = q.at(14, 3);
        let start = f.at(12, stair);
        route(
            &mut b.tile,
            y,
            start,
            end,
            1 + i32::from(f.2 == 0) + k / 4 - (k - 1) / 4,
        );
    }
    Ok(())
}

pub(super) fn retime(b: &mut Builder) -> Result<(), HdlError> {
    let wide = b.width == 48;
    let last_bit = b.width as i32 - 1;
    frontend(&mut b.tile, wide);
    for k in 0..=last_bit {
        let y = 2 * k;
        let t1 = 14 + k / 4;
        for g in 0..if wide { 3 } else { 4 } {
            let n = k - 8 * g;
            if n < 0 {
                continue;
            }
            let z = 32 * g + if g == 0 { 8 } else { 4 };
            let f = Frame(36, z, 0);
            let q = Frame(52, z, 1);
            if n >= 2 {
                compressor(b, f, q, k, 8 * g + 2)?;
            }
            let mut lanes = vec![];
            for j in 4 * g..4 * g + 4 {
                if 2 * j > k {
                    break;
                }
                let time = 12 + (j + 1) / 2 + (k - 2 * j) / 4 + if j == 15 { 3 } else { 0 };
                if k == 2 * j && j % 4 != 3 {
                    lanes.push(((30, 8 * j), time));
                }
                lanes.push(((30, 8 * j + 3), time));
            }
            for ((src, phase), (dst, offset)) in lanes.into_iter().zip([
                (f.at(0, 1), 0),
                (f.at(0, 4), 0),
                (f.at(4, 6), 2),
                (q.at(10, 8), 6),
            ]) {
                route(&mut b.tile, y, src, dst, t1 + offset - phase);
            }
        }
        let t2 = t1 + 14;
        let t3 = t2 + 13;
        if (6..last_bit).contains(&k) {
            for x in 65..69 {
                let p = (x, y, 38);
                let name = b.tile.build.labels.remove(&p).unwrap();
                b.tile.build.cells.remove(&p);
                b.tile.build.cells.remove(&(x, y - 1, 38));
                b.dust((x, y, 39), &name)?;
            }
            b.dust((65, y, 38), &format!("s3_g0_b{k}_sum"))?;
            rep(&mut b.tile, (65, y, 38), "south", 1);
        }
        let last = Frame(65, 64, -1);
        for g in 0..2 {
            let f = if g == 0 {
                Frame(64, 37, 1)
            } else {
                Frame(55, 98, -1)
            };
            let n = k - 16 * g;
            if n < 0 {
                continue;
            }
            if n >= 6 {
                compressor(b, f, f, k, 16 * g + 6)?;
            }
            let mut lanes = vec![];
            for j in 2 * g..2 * g + 2 {
                let m = k - 8 * j;
                if wide && j == 3 && m >= 0 {
                    lanes.push(((30, 99), 16 + m / 4));
                    continue;
                }
                if m == -2 {
                    lanes.push(((33, 32 * j - 2), 2 + 2 * j + 6));
                }
                if m < 0 {
                    continue;
                }
                let z = 32 * j + if j == 0 { 8 } else { 4 };
                if m < 2 {
                    lanes.push(((36, z + 1), t1));
                    if m == 0 {
                        lanes.push(((36, z + 4), t1));
                    }
                } else {
                    lanes.push(((48, z + 18), t1 + 10));
                    if m > 2 {
                        lanes.push(((45, z + 23), t1 + 12 + (k - 1) / 4 - k / 4));
                    }
                }
            }
            for ((src, phase), (dst, offset)) in lanes.into_iter().zip([
                (f.at(0, 1), 0),
                (f.at(0, 4), 0),
                (f.at(4, 6), 2),
                (f.at(10, 8), 5),
            ]) {
                route(&mut b.tile, y, src, dst, t2 + g + offset - phase);
            }
        }
        if k >= 14 {
            compressor(b, last, last, k, 14)?;
        }
        let mut lanes = vec![];
        for g in 0..2 {
            let f = if g == 0 {
                Frame(64, 37, 1)
            } else {
                Frame(55, 98, -1)
            };
            let n = k - 16 * g;
            if n == -2 {
                lanes.push(((33, 62), 12));
            }
            if n < 0 {
                continue;
            }
            if n < 6 {
                lanes.push((f.at(0, 1), t2 + g));
                if n == 0 || n > 2 {
                    lanes.push((f.at(0, 4), t2 + g));
                }
            } else {
                lanes.push((f.at(18, 4), t2 + g + 9));
                if n > 6 {
                    lanes.push((f.at(23, 8), t2 + g + 11 + (k - 1) / 4 - k / 4));
                }
            }
        }
        for ((src, phase), (dst, offset)) in lanes.into_iter().zip([
            (last.at(0, 1), 0),
            (last.at(0, 4), 0),
            (last.at(4, 6), 2),
            (last.at(10, 8), 5),
        ]) {
            route(&mut b.tile, y, src, dst, t3 + offset - phase);
        }
        let at = |u, v| last.at(32 + u, v);
        let point = |u, v| last.point(32 + u, y, v);
        let t = &mut b.tile;
        let time = 51 + 3 * ((k + 4) / 7).min(if wide { 7 } else { 4 });
        if k >= 14 && k < last_bit {
            for z in 34..=37 {
                let p = (65, y, z);
                if t.build.cells[&p].contains("repeater") {
                    t.build.cells.insert(p, DUST.into());
                    t.build.labels.insert(p, format!("s3_g0_b{k}_sum"));
                }
            }
        }
        let (src, start) = if k < 14 {
            (last.at(0, 1), t3)
        } else {
            (last.at(18, 4), t3 + 9)
        };
        route(t, y, src, at(-1, 0), time - start);
        if k == 0 || (k > 2 && k != 6 && k != 14) {
            let (src, start) = if k < 14 {
                (last.at(0, 4), t3)
            } else {
                (last.at(23, 8), t3 + 11 + (k - 1) / 4 - k / 4)
            };
            route(t, y, src, at(-1, 3), time - start);
        }
        if k < last_bit {
            // Rear B tap is one tick ahead of the parity strip input.
            rep(t, point(0, 6), "south", 1);
            delay(t, point(2, 6), 2);
            rep(t, point(1, 6), "south", 1);
            rep(t, point(4, 1), "south", 2);
            if k % 7 == 2 {
                for (u, v) in [(6, 6), (7, 5)] {
                    t.build
                        .cells
                        .insert(last.point(32 + u, y + 2, v), SOLID.into());
                }
            }
        } else {
            rep(t, point(4, 1), "south", 2);
        }
        if k < last_bit && k % 7 == 3 {
            rep(t, point(10, 5), "south", 2);
            delay(t, point(11, 5), 2);
        }
        rep(t, point(8, 1), "south", 2);
        rep(t, point(7, 1), "south", 1);
        if wide {
            let mut sites = (16..=21)
                .map(|u| (point(u, 3), "south"))
                .collect::<Vec<_>>();
            sites.extend((69..=75).map(|x| ((x, y, 10), "west")));
            pad(t, &sites, Mul24::LATENCY_GT as i32 / 2 - time - 10);
            continue;
        }
        // Share the last part of the delay with the enable riser. The
        // top eight lanes have no spare input delay at the output gate.
        let catch_up = i32::from((24..28).contains(&k));
        let tap = k / 4 + catch_up;
        let before = 66 + tap - time - 10;
        if before == 0 {
            let p = point(20, 3);
            t.build.cells.insert(p, DUST.into());
            t.build.labels.insert(p, format!("cpa_b{k}_p2_p"));
        } else {
            pad(
                t,
                &(16..=20)
                    .map(|u| (point(u, 3), "south"))
                    .collect::<Vec<_>>(),
                before,
            );
        }
        delay(t, point(21, 2), 1 + catch_up);
        pad(
            t,
            &(69..=73).map(|x| ((x, y, 10), "west")).collect::<Vec<_>>(),
            8 - tap,
        );
    }
    if wide {
        return Ok(());
    }
    // One common delay line, tucked underneath the last compressor.
    for z in [20, 21] {
        let state = b.tile.build.cells.remove(&(66, -2, z)).unwrap();
        b.put((66, -2, z + 31), &state)?;
    }
    b.tile.inputs.insert("en".into(), vec![(66, -2, 52)]);
    for z in 20..=50 {
        b.on(
            (66, -2, z),
            &repeater("south").replace("delay=1", "delay=2"),
        )?;
    }
    Ok(())
}

impl FoldedMul32 {
    /// Game ticks between changing inputs together and receiving Y.
    pub const SYNC_LATENCY_GT: usize = 150;
    /// Minimum tested number of game ticks between successive words.
    pub const SYNC_INTERVAL_GT: usize = 6;
    /// Named, digital phase checks in tile coordinates. The third field
    /// is the expected edge time in game ticks from a common input launch.
    /// Hold the input to obtain each signal's active reference level first.
    pub fn sync_probes() -> Vec<(String, Point, usize)> {
        let mut out = Vec::new();
        for g in 0..16 {
            for k in 2 * g..32 {
                let rt = 12 + (g + 1) / 2 + (k - 2 * g) / 4 + if g == 15 { 3 } else { 0 };
                out.push((
                    format!("pp_{g}_{k}"),
                    (30, 2 * k, 8 * g + 3),
                    2 * rt as usize,
                ));
            }
        }
        for (stage, g, f, q, first, base, turn) in (0..4)
            .map(|g| {
                let z = if g == 0 { 8 } else { 32 * g + 4 };
                (1, g, Frame(36, z, 0), Frame(52, z, 1), 8 * g + 2, 14, 1)
            })
            .chain(
                [
                    (2, 0, Frame(64, 37, 1), 6, 28),
                    (2, 1, Frame(55, 98, -1), 22, 29),
                    (3, 0, Frame(65, 64, -1), 14, 41),
                ]
                .into_iter()
                .map(|(stage, g, f, k, base)| (stage, g, f, f, k, base, 0)),
            )
        {
            for k in first..32 {
                let name = format!("s{stage}_g{g}_b{k}");
                let t = base + k / 4;
                out.push((
                    format!("{name}_fa"),
                    f.point(8, 2 * k, 5),
                    2 * (t + 4) as usize,
                ));
                out.push((
                    format!("{name}_sum"),
                    q.point(18, 2 * k, 4),
                    2 * (t + 9 + turn) as usize,
                ));
                if k > first {
                    let x = if turn == 1 { 7 } else { 8 };
                    out.push((
                        format!("{name}_carry"),
                        q.point(23, 2 * k, x),
                        2 * (base + (k - 1) / 4 + 11 + turn) as usize,
                    ));
                }
            }
        }
        for k in 0..32 {
            let rt = 51 + 3 * ((k + 4) / 7).min(4);
            for (u, v, dt) in [(3, 1, 2), (15, 3, 10)] {
                out.push((
                    format!("cpa_{k}_{dt}"),
                    (65 + v, 2 * k, 32 - u),
                    2 * (rt + dt) as usize,
                ));
            }
            out.push((format!("y_{k}"), (74, 2 * k, 10), Self::SYNC_LATENCY_GT));
        }
        out
    }
}
