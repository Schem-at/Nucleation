use super::Product;

// The initial terms are the late-arriving feedback paths. Keep them fixed.
// Later terms may share more wiring if their active columns overlap.
pub(super) fn compact(rows: &mut [Product], layers: usize, fixed: usize, pins: &[i32]) {
    if rows.len().saturating_sub(fixed) < 2 {
        return;
    }
    let len = rows.len();
    let depth = len.div_ceil(layers);
    let lanes: Vec<_> = rows
        .iter()
        .map(|(a, q)| {
            let inputs = a
                .iter()
                .rev()
                .fold(0u64, |m, t| m * 2 + u64::from(t.is_some()));
            let outputs = q.iter().rev().fold(0u128, |m, &v| m * 2 + u128::from(v));
            (inputs, outputs)
        })
        .collect();

    // Each address and output riser costs 32 blocks per extra deck.
    // On a deck the last used row j needs 6j+22 input or 6j+6 output
    // blocks. East-west wires, decoder taps and terminal contacts are fixed.
    let cost = |order: &[usize]| {
        let (mut a, mut q, mut blocks) = (0, 0, 0);
        for (deck, lines) in order.chunks(depth).enumerate().rev() {
            let (mut aa, mut qq) = (0, 0);
            for (j, &id) in lines.iter().enumerate().rev() {
                let (addr, outputs) = lanes[id];
                blocks += (6 * j as u32 + 22) * (addr & !aa).count_ones()
                    + (6 * j as u32 + 6) * (outputs & !qq).count_ones();
                aa |= addr;
                qq |= outputs;
            }
            blocks += 32 * deck as u32 * ((aa & !a).count_ones() + (qq & !q).count_ones());
            a |= aa;
            q |= qq;
        }
        blocks
    };

    // Bound the deepest repeater chain by the starting order. Every five
    // rows and each deck add one repeater in each direction. The row
    // itself crosses one repeater per four lanes on either side.
    let span: Vec<_> = rows
        .iter()
        .map(|(a, q)| {
            let end = 4 * q.iter().rposition(|&v| v).unwrap_or(0) as i32;
            a.iter()
                .enumerate()
                .filter_map(|(i, &test)| {
                    let expected = test?;
                    let x = pins[i] + 2;
                    let stages = if x < end {
                        (end + 1).div_euclid(16) - x.div_euclid(16)
                    } else {
                        (x - 1).div_euclid(16) - (end - 1).div_euclid(16)
                    };
                    Some(stages as usize + usize::from(!expected))
                })
                .max()
                .unwrap_or(0)
        })
        .collect();
    let penalty = |i: usize| 2 * (i / depth + i % depth / 5);
    let limit = (fixed..len).map(|i| span[i] + penalty(i)).max().unwrap();

    // Deterministic threshold acceptance. Save the cheapest order seen.
    let mut seed = 7u64;
    let mut pick = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        fixed + (seed % (len - fixed) as u64) as usize
    };
    let mut order: Vec<_> = (0..len).collect();
    let mut best = order.clone();
    let mut score = cost(&order);
    let mut low = score;
    for threshold in (0..=30).rev() {
        for _ in 0..32 * len {
            let (i, j) = (pick(), pick());
            if i == j || span[order[i]] + penalty(j) > limit || span[order[j]] + penalty(i) > limit
            {
                continue;
            }
            order.swap(i, j);
            let trial = cost(&order);
            if trial <= score + 2 * threshold {
                score = trial;
                if trial < low {
                    low = trial;
                    best.copy_from_slice(&order);
                }
            } else {
                order.swap(i, j);
            }
        }
    }
    let old = rows.to_vec();
    for (row, id) in rows.iter_mut().zip(best) {
        row.clone_from(&old[id]);
    }
}
