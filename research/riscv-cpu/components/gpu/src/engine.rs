use super::*;
use logic::*;

fn trig(l: &Logic, a: &[Bit]) -> (Word, Word) {
    let neg = l.invert(&a[..6]);
    let rows: Word = (0..64)
        .map(|k| {
            l.nand(
                &(0..6)
                    .map(|b| if k >> b & 1 == 1 { a[b] } else { neg[b] })
                    .collect::<Word>(),
            )
        })
        .collect();
    let quadrant = |offset: usize| -> Word {
        (0..10)
            .map(|b| {
                let terms: Word = (0..64)
                    .filter(|&k| {
                        let theta = (k + offset) as f64 * std::f64::consts::TAU / 256.;
                        ((theta.sin() * 256.).round() as i16) >> b & 1 != 0
                    })
                    .map(|k| rows[k])
                    .collect();
                if terms.is_empty() {
                    l.and(&[neg[0], a[0]])
                } else {
                    l.nand(&terms)
                }
            })
            .collect()
    };
    let table = [0, 64, 128, 192].map(quadrant);
    let wave = |i: usize| {
        let mut v = l.mux(
            a[7],
            &l.mux(a[6], &table[(i + 3) % 4], &table[i + 2]),
            &l.mux(a[6], &table[i + 1], &table[i]),
        );
        v.resize(16, v[9]);
        v
    };
    (wave(0), wave(1))
}
pub fn build_rom() -> BuiltTile {
    let l = Logic::default();
    let a = l.input("angle", 8);
    let (s, c) = trig(&l, &a);
    l.strobed("sin", &s);
    l.strobed("cos", &c);
    l.build("gpu_rom")
}

// Sign extend into the 24-bit ring. Bits >=24 never enter the result.
fn multiply(l: &Logic, a: &[Bit], b: &[Bit], start: Bit) -> Word {
    let zero = l.and(&[start, l.not(start)]);
    let x = l.reg(24);
    let y = l.reg(24);
    let sum = l.reg(24);
    let mut aa = a.to_vec();
    aa.resize(24, a[15]);
    let mut bb = b.to_vec();
    bb.resize(24, b[15]);
    let mut shifted = vec![zero];
    shifted.extend_from_slice(&x[..23]);
    l.next(&x, &l.mux(start, &aa, &shifted));
    let mut shr = y[1..].to_vec();
    shr.push(zero);
    l.next(&y, &l.mux(start, &bb, &shr));
    let rhs: Word = x.iter().map(|&s| l.and(&[s, y[0]])).collect();
    let added = l.add(&sum, &rhs, zero).0;
    let run = l.not(start);
    l.next(
        &sum,
        &added.iter().map(|&s| l.and(&[run, s])).collect::<Word>(),
    );
    sum[8..].to_vec()
}
pub fn build_math_mmio() -> BuiltTile {
    let l = Logic::default();
    let a = l.input("mul_a", 16);
    let b = l.input("mul_b", 16);
    let start = l.input("start", 1)[0];
    let p = multiply(&l, &a, &b, start);
    let angle = l.input("angle", 8);
    let (s, c) = trig(&l, &angle);
    l.strobed("product", &p);
    l.strobed("sin", &s);
    l.strobed("cos", &c);
    l.build("gpu_math")
}

struct Line {
    x: Word,
    y: Word,
    busy: Bit,
}
fn line(l: &Logic, start: Bit, ends: &[Word; 4]) -> Line {
    let [x0, y0, x1, y1] = ends;
    let one = l.or(&[start, l.not(start)]);
    let zero = l.not(one);
    let hold = |s: &[Bit]| {
        let q = l.reg(s.len());
        l.next(&q, &l.mux(start, s, &q));
        q
    };
    let delta = |a: &[Bit], b: &[Bit]| {
        let (f, inc) = l.add(b, &l.invert(a), one);
        let r = l.add(a, &l.invert(b), one).0;
        (l.mux(inc, &f, &r), inc)
    };
    let (dx, inc_x) = delta(x0, x1);
    let (dy, inc_y) = delta(y0, y1);
    let wide = l.add(&dx, &l.invert(&dy), one).1;
    let longer = l.mux(wide, &dx, &dy);
    let major = hold(&longer);
    let minor = hold(&l.mux(wide, &dy, &dx));
    let flags = hold(&[inc_x, inc_y, wide]);
    let xend = hold(x1);
    let yend = hold(y1);
    let x = l.reg(7);
    let y = l.reg(7);
    let active = l.reg(1);
    let different: Word = x
        .iter()
        .chain(&y)
        .zip(xend.iter().chain(&yend))
        .map(|(&p, &q)| l.xor(p, q))
        .collect();
    let advance = l.and(&[active[0], l.or(&different)]);
    l.next(&active, &[l.or(&[start, advance])]);
    // Unsigned midpoint remainder; equality takes the diagonal step.
    let err = l.reg(7);
    let (mut sum, carry) = l.add(&err, &minor, zero);
    sum.push(carry);
    let mut sub = l.invert(&major);
    sub.push(one);
    let (reduced, diagonal) = l.add(&sum, &sub, one);
    let mut seed = longer[1..].to_vec();
    seed.push(zero);
    l.next(
        &err,
        &l.mux(start, &seed, &l.mux(diagonal, &reduced[..7], &sum[..7])),
    );
    let step = |q: &[Bit], origin: &[Bit], up: Bit, always: Bit| {
        let enable = l.and(&[advance, l.or(&[always, diagonal])]);
        let eq: Word = q.iter().map(|&v| l.not(l.xor(v, up))).collect();
        let moved: Word = (0..7)
            .map(|b| {
                let mut carry = vec![enable];
                carry.extend_from_slice(&eq[..b]);
                l.xor(q[b], l.and(&carry))
            })
            .collect();
        l.next(q, &l.mux(start, origin, &moved));
    };
    step(&x, x0, flags[0], flags[2]);
    step(&y, y0, flags[1], l.not(flags[2]));
    let busy = active[0];
    Line { x, y, busy }
}
pub fn build_bresenham_unit() -> BuiltTile {
    let l = Logic::default();
    let ports = ["x0", "y0", "x1", "y1"].map(|s| l.input(s, 7));
    let p = line(&l, l.input("start", 1)[0], &ports);
    l.strobed("px", &p.x);
    l.strobed("py", &p.y);
    l.output("busy", &[p.busy]);
    l.strobed("plot_strobe", &[p.busy]);
    l.build("gpu_line")
}

pub fn build_controller() -> BuiltTile {
    let l = Logic::default();
    let a = l.input("addr", 7);
    let data = l.input("wdata", 32);
    let we = l.input("we", 1)[0];
    let addr = |i: usize| {
        l.and(
            &(0..7)
                .map(|b| if i >> b & 1 == 1 { a[b] } else { l.not(a[b]) })
                .collect::<Word>(),
        )
    };
    let write = |i| l.and(&[we, addr(i)]);
    let line_cmd = write(1);
    let pixel = write(0);
    let clear = write(2);
    let start = l.or(&[line_cmd, pixel]);
    let ends = [
        data[..7].to_vec(),
        data[7..14].to_vec(),
        l.mux(pixel, &data[..7], &data[14..21]),
        l.mux(pixel, &data[7..14], &data[21..28]),
    ];
    let p = line(&l, start, &ends);
    let color = l.reg(1);
    l.next(
        &color,
        &[l.and(&[l.not(clear), l.mux(start, &data[28..29], &color)[0]])],
    );
    let erase = l.reg(1);
    l.next(&erase, &[clear]);
    let mul = write(3);
    let product = multiply(&l, &data[..16], &data[16..], mul);
    let count = l.reg(5);
    let running = l.or(&count);
    let one = l.or(&[mul, l.not(mul)]);
    let zero = l.not(one);
    let dec = l.add(&count, &[one; 5], zero).0;
    l.next(
        &count,
        &l.mux(
            mul,
            &[zero, zero, zero, one, one],
            &l.mux(running, &dec, &count),
        ),
    );
    let angle = l.reg(8);
    l.next(&angle, &l.mux(write(4), &data[..8], &angle));
    let (mut s, c) = trig(&l, &angle);
    s.extend(c);
    let trig_read = addr(4);
    let mul_read = addr(3);
    let rdata: Word = (0..32)
        .map(|b| {
            let tr = l.nand(&[s[b], trig_read]);
            if b < 16 {
                l.nand(&[tr, l.nand(&[product[b], mul_read])])
            } else {
                l.not(tr)
            }
        })
        .collect();
    l.output("clear_strobe", &[l.and(&[erase[0], l.not(l.phase())])]);
    l.output("color", &color);
    l.output("px", &p.x);
    l.output("plot_strobe", &[l.and(&[p.busy, l.not(l.phase())])]);
    let mut py = p.y;
    py.reverse();
    l.output("py", &py);
    l.output("busy", &[l.or(&[running, p.busy, erase[0]])]);
    l.strobed("rdata", &rdata);
    let mut t = l.build("gpu_controller");
    t.outputs.get_mut("py").unwrap().reverse();
    t
}
