//! Local truth table decomposition. A local factor is private to
//! one LUT, so the ports and dependencies of the input netlist survive.
/// The original arguments occupy the first slots. Each operation appends one result.
#[derive(Clone, Copy)]
pub(super) struct Op(pub usize, pub usize, pub [bool; 4]);

fn table(code: u8) -> [bool; 4] {
    std::array::from_fn(|k| code & (1 << k) != 0)
}

fn ternary(tt: &[bool]) -> Option<Vec<Op>> {
    if tt.len() != 8 || matches!(tt.iter().filter(|&&x| x).count(), 1 | 7) {
        return None;
    }
    // Try f(a,b,c) = h(g(a,b),c). A partition works if the four
    // (a,b) assignments yield only two distinct functions of c.
    for [a, b, c] in [[0, 1, 2], [0, 2, 1], [1, 2, 0]] {
        let rows: [(bool, bool); 4] = std::array::from_fn(|k| {
            let i = ((k & 1) << a) | ((k >> 1) << b);
            (tt[i], tt[i | (1 << c)])
        });
        let first = rows[0];
        let Some(second) = rows.iter().copied().find(|&r| r != first) else {
            continue;
        };
        if rows.iter().any(|&r| r != first && r != second) {
            continue;
        }
        let g = rows.map(|r| r == second);
        let h = [first.0, second.0, first.1, second.1];
        // Leave projections and unused inputs to the standard cover.
        let essential =
            |t: [bool; 4]| (t[0] != t[1] || t[2] != t[3]) && (t[0] != t[2] || t[1] != t[3]);
        if essential(g) && essential(h) {
            return Some(vec![Op(a, b, g), Op(3, c, h)]);
        }
    }
    // A majority of three literals is (a & b) | ((a | b) & c).
    // Put complements in the two-input truth tables.
    for mask in 0..8usize {
        if tt
            .iter()
            .enumerate()
            .all(|(k, &v)| v == ((k ^ mask).count_ones() >= 2))
        {
            let both = 3 ^ (mask & 3);
            let neither = mask & 3;
            return Some(vec![
                Op(0, 1, table(1 << both)),
                Op(0, 1, table(15 ^ (1 << neither))),
                Op(4, 2, table(if mask & 4 == 0 { 8 } else { 2 })),
                Op(3, 5, table(14)),
            ]);
        }
    }
    None
}

// Fix one input, retaining the bit order of all remaining inputs.
fn restrict(tt: &[bool], bit: usize, value: bool) -> Vec<bool> {
    tt.iter()
        .enumerate()
        .filter_map(|(i, &x)| ((i & (1 << bit) != 0) == value).then_some(x))
        .collect()
}

// A single gate can select or invert a literal from each arm. Each
// partial term still has an isolated output before the wired OR.
fn mux(tt: &[bool]) -> Option<Vec<Op>> {
    for select in 0..3 {
        let mut ops = Vec::new();
        for branch in [false, true] {
            let literal = (0..3).filter(|&b| b != select).find_map(|b| {
                let inv = tt[usize::from(branch) << select];
                tt.iter()
                    .enumerate()
                    .all(|(k, &v)| {
                        (k & (1 << select) != 0) != branch || v == ((k & (1 << b) != 0) ^ inv)
                    })
                    .then_some((b, inv))
            });
            if let Some((b, inv)) = literal {
                ops.push(Op(
                    b,
                    select,
                    table(1 << (u8::from(!inv) + 2 * u8::from(branch))),
                ));
            }
        }
        if ops.len() == 2 {
            ops.push(Op(3, 4, table(14)));
            return Some(ops);
        }
    }
    None
}

pub(super) fn factor(tt: &[bool]) -> Option<Vec<Op>> {
    if tt.len() == 8 {
        return ternary(tt).or_else(|| mux(tt));
    }
    if tt.len() != 16 {
        return None;
    }
    // Extract enables, masks and unconditional overrides. Keep the
    // original LUT's external driver, including for complemented gates.
    for pin in 0..4 {
        for active in [false, true] {
            let fixed = restrict(tt, pin, !active);
            if fixed.iter().any(|&v| v != fixed[0]) {
                continue;
            }
            let inner = restrict(tt, pin, active);
            if inner.iter().all(|&v| v == inner[0]) {
                continue;
            }
            let Some(lower) = factor(&inner).or_else(|| split_three(&inner)) else {
                continue;
            };
            let reindex = |i| if i >= pin { i + 1 } else { i };
            let mut ops: Vec<_> = lower
                .into_iter()
                .map(|Op(a, b, t)| Op(reindex(a), reindex(b), t))
                .collect();
            let mask = std::array::from_fn(|i| {
                if (i & 2 != 0) == active {
                    i & 1 != 0
                } else {
                    fixed[0]
                }
            });
            ops.push(Op(3 + ops.len(), pin, mask));
            return Some(ops);
        }
    }
    None
}

fn split_three(tt: &[bool]) -> Option<Vec<Op>> {
    for pin in 0..3 {
        for active in [false, true] {
            let fixed = restrict(tt, pin, !active);
            if fixed.iter().any(|&v| v != fixed[0]) {
                continue;
            }
            let inner = restrict(tt, pin, active);
            if inner.iter().all(|&v| v == inner[0]) {
                continue;
            }
            let mask = std::array::from_fn(|i| {
                if (i & 2 != 0) == active {
                    i & 1 != 0
                } else {
                    fixed[0]
                }
            });
            return Some(vec![
                Op(
                    usize::from(pin == 0),
                    if pin == 2 { 1 } else { 2 },
                    inner.try_into().unwrap(),
                ),
                Op(3, pin, mask),
            ]);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_factored_truth_table_has_the_original_function() {
        for bits in [3, 4] {
            let entries = 1 << bits;
            let mut expanded = 0;
            for mask in 0..(1u32 << entries) {
                let table: Vec<bool> = (0..entries).map(|k| mask & (1 << k) != 0).collect();
                let Some(ops) = factor(&table) else {
                    assert!(
                        bits != 3 || !matches!(mask, 0x96 | 0x69 | 0xe8 | 0x17),
                        "missed parity or majority"
                    );
                    continue;
                };
                expanded += 1;
                for (k, &want) in table.iter().enumerate() {
                    let mut values: Vec<_> = (0..bits).map(|i| k & (1 << i) != 0).collect();
                    for &Op(a, b, func) in &ops {
                        let index = usize::from(values[a]) + 2 * usize::from(values[b]);
                        values.push(func[index]);
                    }
                    assert_eq!(values.last(), Some(&want), "mask {mask:#x} input {k:03b}");
                }
            }
            assert!(expanded > 0);
        }
    }
}
