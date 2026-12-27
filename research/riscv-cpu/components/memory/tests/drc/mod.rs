//! Independent checks over the final block states, including flashed cells.
use astra_memory::BuiltTile;
use std::collections::VecDeque;

pub fn check(t: &BuiltTile, sparse_rom: bool) {
    for bus in t.inputs.values().chain(t.outputs.values()) {
        for pair in bus.windows(2) {
            let ((x, y, z), (a, b, c)) = (pair[0], pair[1]);
            assert!(matches!((a - x, b - y, c - z), (2, 0, 0) | (0, 2, 0)));
        }
    }
    let (w, h, d) = t.dims;
    let row = (w + 4) as usize;
    let layer = row * (d + 4) as usize;
    let index = |(x, y, z)| (x + 2) as usize + (z + 2) as usize * row + (y + 2) as usize * layer;
    const SOLID: u8 = 17;
    const GLASS: u8 = 18;
    const DUST: u8 = 16;
    let mut grid = vec![0u8; layer * (h + 4) as usize];
    for (&p, v) in &t.blocks {
        grid[index(p)] = match v.split('[').next().unwrap() {
            "minecraft:target" | "minecraft:stone" => SOLID,
            "minecraft:glass" => GLASS,
            "minecraft:redstone_wire" => DUST,
            "minecraft:repeater"
            | "minecraft:comparator"
            | "minecraft:lever"
            | "minecraft:redstone_wall_torch"
            | "minecraft:redstone_torch" => 0,
            _ => panic!("unrecognized state {v}"),
        }
    }
    let mut queue = VecDeque::new();
    for (&p, v) in &t.blocks {
        let i = index(p);
        if grid[i] >= SOLID {
            continue;
        }
        let back = if v.contains("facing=north") {
            i - row
        } else if v.contains("facing=south") {
            i + row
        } else if v.contains("facing=east") {
            i + 1
        } else {
            i - 1
        };
        let front = 2 * i - back;
        let wall = v.starts_with("minecraft:redstone_wall_torch");
        let anchor = if wall { front } else { i - layer };
        assert!(
            grid[anchor] == SOLID
                || (grid[anchor] == GLASS
                    && (v.starts_with("minecraft:redstone_wire")
                        || v.starts_with("minecraft:repeater"))),
            "unsupported {v} at {p:?}"
        );
        if wall {
            assert_ne!(grid[i + layer], SOLID, "wall torch bleeds up at {p:?}");
            queue.push_back((back, 15));
        } else if v.starts_with("minecraft:lever") {
            queue.push_back((i + row, 15));
        } else if v.starts_with("minecraft:redstone_torch") && grid[i + layer] == SOLID {
            queue.push_back((i + 2 * layer, 15));
        } else if v.starts_with("minecraft:comparator") {
            assert_eq!(grid[front], SOLID);
            queue.push_back((2 * front - i, 15));
        } else if v.starts_with("minecraft:repeater") {
            queue.push_back((front, 15));
        }
    }
    // Upper bound from all physical launch points. Verify the reach of
    // every segment even when the particular flashed word drives zero.
    while let Some((i, power)) = queue.pop_front() {
        if grid[i] != DUST {
            continue;
        }
        grid[i] = power;
        if power == 1 {
            continue;
        }
        for j in [i + 1, i - 1, i - row, i + row] {
            if grid[j] == DUST {
                queue.push_back((j, power - 1));
            }
            if grid[i + layer] != SOLID && grid[j + layer] == DUST {
                queue.push_back((j + layer, power - 1));
            }
            if grid[i - layer] == SOLID && grid[j] != SOLID && grid[j - layer] == DUST {
                queue.push_back((j - layer, power - 1));
            }
        }
    }
    for i in grid
        .iter()
        .enumerate()
        .filter_map(|(i, &v)| (v == DUST).then_some(i))
    {
        // An unpopulated ROM collector before the first booster has
        // no source. Never excuse a run falling off the end of SS 1.
        let (x, y, z) = (i % row - 2, i / layer - 2, i % layer / row - 2);
        if sparse_rom
            && (21..=51).contains(&y)
            && y % 2 == 1
            && x >= 23
            && (x - 23) % 4 == 0
            && (40..=50).contains(&z)
            && [i + 1, i - 1, i - row, i + row]
                .iter()
                .all(|&j| !(1..=15).contains(&grid[j]))
        {
            continue;
        }
        panic!(
            "unreachable dust at {:?}",
            (i % row - 2, i / layer - 2, i % layer / row - 2)
        );
    }
}
