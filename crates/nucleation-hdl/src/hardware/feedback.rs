//! Word-wide connections between physical tiles. Route a single horizontal
//! outline and repeat it at the contacts' heights. Every turn is dust and
//! every straight section gets restoration before the signal expires.
use super::{Hardware, Tile};
use crate::{
    pla::{repeater, DUST},
    HdlError,
};

pub(super) struct Feedback {
    pub logic: Hardware,
    pub operands: Vec<String>,
    pub result: String,
}

fn failure(why: &str) -> HdlError {
    HdlError::Layout(format!("word connection: {why}"))
}
fn turn(line: &mut Vec<(i32, i32)>, (x, z): (i32, i32)) -> Result<(), HdlError> {
    let &(a, b) = line.last().unwrap();
    let dx = x - a;
    let dz = z - b;
    if dx != 0 && dz != 0 {
        return Err(failure("diagonal bend"));
    }
    for i in 1..=dx.abs() + dz.abs() {
        line.push((a + i * dx.signum(), b + i * dz.signum()));
    }
    Ok(())
}

impl Tile {
    // Horizontal, east-facing interfaces. Consume an input lever and
    // turn its contact into a buffer. Restore at the source, then at
    // intervals along the straight runs. Keep elbows available for dust.
    fn word(&mut self, source: &str, target: &str, via: &[(i32, i32)]) -> Result<(), HdlError> {
        let from = &self.outputs[source];
        let to = self
            .inputs
            .remove(target)
            .ok_or_else(|| failure("missing input"))?;
        if from.len() != to.len() || from.is_empty() {
            return Err(failure("width mismatch"));
        }
        let (sx, _, sz) = from[0];
        let (tx, _, tz) = to[0];
        let mut line = vec![(sx, sz)];
        for &p in via.iter().chain([&(tx + 1, tz)]) {
            turn(&mut line, p)?;
        }
        if line.len() < 4 || line[1] != (sx + 1, sz) || line[line.len() - 2] != (tx, tz) {
            return Err(failure(
                "expected an east-facing dust source and west-facing input",
            ));
        }
        let mut states = vec![];
        let mut distance = 0;
        for (j, three) in line.windows(3).enumerate() {
            let [(a, b), (x, z), (u, v)] = [three[0], three[1], three[2]];
            let end = j + 3 == line.len();
            let straight = (x - a, z - b) == (u - x, v - z);
            if !straight && (j == 0 || end) {
                return Err(failure("missing straight lead"));
            }
            let state = if straight && (j == 0 || end || distance >= 10) {
                distance = 0;
                repeater(match (a - x, b - z) {
                    (-1, 0) => "west",
                    (1, 0) => "east",
                    (0, -1) => "north",
                    _ => "south",
                })
            } else {
                distance += 1;
                if distance >= 15 {
                    return Err(failure("insufficient signal strength"));
                }
                DUST.to_owned()
            };
            states.push(((x, z), state));
        }
        for (i, (&(x, y, z), dest)) in from.iter().zip(to).enumerate() {
            if (x, z) != (sx, sz) || dest != (tx, y, tz) {
                return Err(failure("contact columns or bit heights differ"));
            }
            self.build.cells.remove(&dest);
            for ((x, z), state) in &states {
                let p = (*x, y, *z);
                let base = (*x, y - 1, *z);
                if p != dest && self.build.cells.contains_key(&base) {
                    return Err(failure("occupied support"));
                }
                self.build
                    .cells
                    .entry(base)
                    .or_insert_with(|| "minecraft:glass".into());
                if self.build.cells.insert(p, state.clone()).is_some() {
                    return Err(failure("occupied path"));
                }
                if state == DUST {
                    self.build.labels.insert(p, format!("{source}[{i}]"));
                }
            }
        }
        Ok(())
    }
}

impl Feedback {
    pub fn connect(&self, mut bank: Tile) -> Result<Tile, HdlError> {
        let op = self.logic.tile()?;
        let reads = self.operands.len();
        if reads == 0 || reads > 2 {
            return Err(failure("expected one or two read ports"));
        }
        let mut order: Vec<_> = (0..reads).collect();
        order.sort_by_key(|&r| op.inputs[&self.operands[r]][0].2);
        // Both mirrored read planes are interchangeable. Match their
        // physical order to the operand pins, including address inputs.
        if reads == 2 && order[0] == 0 {
            for (ports, a, b) in [
                (&mut bank.outputs, "q0", "q1"),
                (&mut bank.inputs, "read_addr0", "read_addr1"),
            ] {
                if let (Some(left), Some(right)) = (ports.remove(a), ports.remove(b)) {
                    ports.insert(a.into(), right);
                    ports.insert(b.into(), left);
                }
            }
        }
        let (lo, hi) = bank.build.bounds();
        let (op_lo, op_hi) = op.build.bounds();
        let first = op.inputs[&self.operands[order[0]]][0];
        let last = op.inputs[&self.operands[order[reads - 1]]][0];
        let q = bank.outputs[&format!("q{}", order[0])][0];
        let other = bank.outputs[&format!("q{}", order[reads - 1])][0];
        let shift = (
            hi.0 + 6 - op_lo.0,
            q.1 - first.1,
            (q.2 + other.2 - first.2 - last.2) / 2,
        );
        bank.place("op", &op, shift)?;
        // With nested z intervals the two jogs cannot cross. If a custom
        // tile violates that assumption, word() detects the collision.
        for (i, name) in self.operands.iter().enumerate() {
            let source = format!("q{i}");
            let input = format!("op.{name}");
            let (sx, _, sz) = bank.outputs[&source][0];
            let (tx, _, tz) = bank.inputs[&input][0];
            let mid = (sx + tx) / 2;
            bank.word(&source, &input, &[(mid, sz), (mid, tz)])?;
        }
        let out = format!("op.{}", self.result);
        let inward = bank.inputs["data"][0];
        let z = bank.outputs[&out][0].2;
        let right = op_hi.0 + shift.0 + 3;
        let left = lo.0.min(inward.0) - 3;
        let outer = bank
            .build
            .cells
            .keys()
            .filter(|p| p.1 >= inward.1 - 1)
            .map(|p| p.2)
            .max()
            .unwrap()
            + 3;
        bank.word(
            &out,
            "data",
            &[(right, z), (right, outer), (left, outer), (left, inward.2)],
        )?;
        for (name, _) in self.logic.input_ports() {
            if let Some(p) = bank.inputs.remove(&format!("op.{name}")) {
                bank.inputs.insert(format!("op_{name}"), p);
            }
        }
        for (name, _) in self.logic.output_ports() {
            let p = bank.outputs.remove(&format!("op.{name}")).unwrap();
            bank.outputs.insert(format!("op_{name}"), p);
        }
        Ok(bank)
    }
}
