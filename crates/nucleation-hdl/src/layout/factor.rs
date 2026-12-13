//! Exact three-input truth table lowering. A local factor is private to
//! one LUT, so the ports and dependencies of the input netlist survive.
/// Inputs occupy slots 0..3. Each operation appends one result.
#[derive(Clone, Copy)]
pub(super) struct Op(pub usize, pub usize, pub [bool; 4]);

fn table(code: u8) -> [bool; 4] {
    std::array::from_fn(|k| code & (1 << k) != 0)
}

pub(super) fn factor(tt: &[bool]) -> Option<Vec<Op>> {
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_factored_truth_table_has_the_original_function() {
        for mask in 0..256u16 {
            let table: [bool; 8] = std::array::from_fn(|k| mask & (1 << k) != 0);
            let Some(ops) = factor(&table) else {
                assert!(
                    !matches!(mask, 0x96 | 0x69 | 0xe8 | 0x17),
                    "missed parity or majority"
                );
                continue;
            };
            for (k, &want) in table.iter().enumerate() {
                let mut values = vec![k & 1 != 0, k & 2 != 0, k & 4 != 0];
                for &Op(a, b, func) in &ops {
                    let index = usize::from(values[a]) + 2 * usize::from(values[b]);
                    values.push(func[index]);
                }
                assert_eq!(values.last(), Some(&want), "mask {mask:#x} input {k:03b}");
            }
        }
    }
}
