//! A three-column reduction tree for a 32-bit low product.
//! The spatial shift stays inside the radix-4 front end. After the first
//! reduction the outer pairs face each other, so only the middle two rows
//! feed the last compressor. The last reduction and carry adder run north.
use super::*;

/// Combinational, gated 32 × 32 → low 32 multiplier with a folded carry-save tree.
/// A and B enter from the west, Y leaves on the east and en is below the output gate.
#[derive(Clone, Copy, Debug, Default)]
pub struct FoldedMul32;
impl FoldedMul32 {
    /// Z distance between adjacent copies, including one insulating air row.
    pub const PITCH_Z: i32 = 129;
    /// Construct a folded 32-bit low-product multiplier.
    pub fn new() -> Self {
        Self
    }
    /// Build the logical circuit and the independent folded physical layout.
    pub fn build(self) -> Result<Hardware, HdlError> {
        Hardware::new(build_component()?, generate_folded)
    }
}

type Lane = (i32, i32);
type Row = Vec<(bool, Option<String>)>;

// Route between an existing compressor output and the back of the
// receiving repeater. The bend itself must always stay dust.
fn run(b: &mut Builder, bit: usize, net: &str, points: &[Lane]) -> Result<(), HdlError> {
    let mut path = vec![points[0]];
    for pair in points.windows(2) {
        let [(x, z), (u, v)] = [pair[0], pair[1]];
        assert!(x == u || z == v);
        for i in 1..=(u - x).abs() + (v - z).abs() {
            path.push((x + i * (u - x).signum(), z + i * (v - z).signum()));
        }
    }
    let y = bit as i32 * 2;
    let straight = |i: usize| path[i - 1].0 == path[i + 1].0 || path[i - 1].1 == path[i + 1].1;
    // Worst output is six dust from the last driver in a 4:2 slice.
    let mut remaining = 9usize;
    for i in 1..path.len() - 1 {
        let (x, z) = path[i];
        let next = (i + 1..path.len() - 1)
            .find(|&j| straight(j))
            .unwrap_or(path.len() - 1);
        if straight(i) && next - i > remaining {
            let face = match (x - path[i - 1].0, z - path[i - 1].1) {
                (1, 0) => "west",
                (-1, 0) => "east",
                (0, 1) => "north",
                _ => "south",
            };
            b.put((x, y - 1, z), TREAD)?;
            b.put((x, y, z), &repeater(face))?;
            remaining = 15;
        } else {
            b.tread_dust((x, y, z), net)?;
            remaining = remaining
                .checked_sub(1)
                .ok_or_else(|| HdlError::Layout(format!("weak {net}")))?;
        }
    }
    Ok(())
}

// Rotate a bank without changing Y or the bit order. All generated dust
// uses the direction-neutral state. Only repeaters, comparators and torches
// have facing properties.
fn turn(dst: &mut Builder, src: Builder, origin: Lane, dir: i32) -> Result<(), HdlError> {
    let map = |(x, y, z): Point| (origin.0 - dir * z, y, origin.1 + dir * x);
    for (p, mut state) in src.tile.build.cells {
        if state.contains("facing=") {
            let faces = ["east", "south", "west", "north"];
            for (i, d) in faces.iter().enumerate() {
                let was = format!("facing={d}");
                if state.contains(&was) {
                    state = state.replace(
                        &was,
                        &format!("facing={}", faces[(i as i32 + dir).rem_euclid(4) as usize]),
                    );
                    break;
                }
            }
        }
        dst.put(map(p), &state)?;
    }
    dst.tile
        .build
        .labels
        .extend(src.tile.build.labels.into_iter().map(|(p, n)| (map(p), n)));
    for (k, pts) in src.tile.inputs {
        dst.tile
            .inputs
            .insert(k, pts.into_iter().map(map).collect());
    }
    Ok(())
}

// An absent carry before the first active Booth group needs no wire.
// Preserve the correction bits at group boundaries 3, 7 and 11.
fn bank(
    stage: usize,
    group: usize,
    low: &Row,
    origin: Lane,
    dir: i32,
    dst: &mut Builder,
    sync: bool,
) -> Result<Row, HdlError> {
    let mut local = Builder::new();
    local.width = dst.width;
    let mut out = vec![(false, None); dst.width];
    let start = group * 16;
    let hot = start + if stage == 2 { 6 } else { 14 };
    let (x, z) = if stage == 3 { (94, 14) } else { (0, 0) };
    for bit in start..dst.width {
        let tag = format!("s{stage}_g{group}_b{bit}");
        let carry = if bit < hot {
            local.passthrough_slice(x, z, bit, low[bit].1.is_some(), &tag)?;
            low[bit].1.as_ref().map(|_| format!("{tag}_pass_c"))
        } else {
            local.compressor_4to2(x, z, bit, bit > hot, &tag)?;
            (bit > hot).then(|| format!("s{stage}_g{group}_b{}_carry_up", bit - 1))
        };
        out[bit] = (true, carry);
    }
    if stage == 3 {
        finish_product(
            &mut local,
            &out,
            if dst.width == 48 {
                Floorplan::Wide
            } else if sync {
                Floorplan::Sync
            } else {
                Floorplan::Folded
            },
        )?;
    }
    turn(dst, local, (origin.0 + dir * z, origin.1 - dir * x), dir)?;
    Ok(out)
}

// Bend a single compressor after its first full adder. The north carry
// stair already ends on the column that becomes the next full adder's
// third input. The two products leave its east edge on separate lanes.
pub(super) fn elbow(
    b: &mut Builder,
    x: i32,
    z: i32,
    g: usize,
    bit: usize,
) -> Result<(bool, Option<String>), HdlError> {
    let n = bit - 8 * g;
    let y = 2 * bit as i32;
    let tag = format!("s1_g{g}_b{bit}");
    if n < 2 {
        for (offset, dx, end, net) in [
            (1, 10, 19, format!("{tag}_sum")),
            (4, 7, 23, format!("{tag}_pass_c")),
        ] {
            if offset == 4 && n == 1 {
                continue;
            }
            b.on((x, y, z + offset), &repeater("west"))?;
            for u in 1..=dx {
                b.dust((x + u, y, z + offset), &net)?;
            }
            for v in offset + 1..=end {
                if v == offset + 3 || v == end - 1 {
                    b.on((x + dx, y, z + v), &repeater("north"))?;
                } else {
                    b.dust((x + dx, y, z + v), &net)?;
                }
            }
            for u in 1..=2 {
                b.dust((x + dx + u, y, z + end), &net)?;
            }
        }
        return Ok((true, (n == 0).then(|| format!("{tag}_pass_c"))));
    }
    b.first_half(x, z, bit, &tag)?;
    if n > 2 {
        let at = if bit % 2 == 1 { 0 } else { 2 };
        let net = format!("s1_g{g}_b{}_cout_up", bit - 1);
        for dz in at..=13 {
            if dz == 7 {
                b.on((x + 13, y, z + dz), &repeater("north"))?;
            } else {
                b.dust((x + 13, y, z + dz), &net)?;
            }
        }
    }
    b.on((x, y, z + 8), &repeater("west"))?;
    b.flat_east(x + 1, x + 8, y, z + 8, &format!("{tag}_x3"))?;
    b.dust((x + 8, y, z + 9), &format!("{tag}_x3"))?;
    let sum = format!("{tag}_s1");
    for u in 9..=11 {
        b.dust((x + u, y, z + 5), &sum)?;
    }
    for v in 6..=9 {
        b.dust((x + 11, y, z + v), &sum)?;
    }
    let mut corner = Builder::new();
    corner.width = b.width;
    corner.second_half(0, 0, bit, &tag)?;
    corner.dust((19, y, 4), &format!("{tag}_sum"))?;
    turn(b, corner, (x + 16, z), 1)?;
    if n > 2 {
        let net = format!("s1_g{g}_b{}_carry_up", bit - 1);
        if bit % 2 == 0 {
            b.dust((x + 9, y, z + 23), &net)?;
        }
        Ok((true, Some(net)))
    } else {
        Ok((true, None))
    }
}

// XZ layout (Y = 2 * result bit)
//                S1        S2         CPA
// PP  0..3    -> elbow ->   v          ^
// PP  4..7    -> elbow ->   +--------> S3
// PP  8..11   -> elbow ->   +----------^
// PP 12..15   -> elbow ->   ^
// The correction wire at bit 14 runs between the two S2 banks. The other
// two corrections occupy vacant S2 input slots at bits 6 and 22.
fn generate_folded() -> Result<Tile, HdlError> {
    generate(false)
}
#[path = "mul32_sync.rs"]
mod sync;
fn generate(sync: bool) -> Result<Tile, HdlError> {
    generate_tree(sync, false)
}
pub(super) fn wide() -> Result<Tile, HdlError> {
    generate_tree(true, true)
}
fn generate_tree(sync: bool, wide: bool) -> Result<Tile, HdlError> {
    let (mut b, s1) = booth_quads(if wide {
        Floorplan::Wide
    } else if sync {
        Floorplan::Sync
    } else {
        Floorplan::Folded
    })?;
    let lo = bank(2, 0, &s1[0], (64, 37), 1, &mut b, sync)?;
    let hi = bank(2, 1, &s1[2], (55, 98), -1, &mut b, sync)?;
    bank(3, 0, &lo, (65, 64), -1, &mut b, sync)?;
    for bit in 0..b.width {
        if wide && bit >= 24 {
            run(
                &mut b,
                bit,
                &format!("pp_12_{bit}_out"),
                &[(30, 99), (36, 99), (36, 104), (61, 104), (61, 98)],
            )?;
        }
        for (g, row) in s1.iter().enumerate() {
            if g == 1 && bit == 6 {
                run(
                    &mut b,
                    bit,
                    "hot_3",
                    &[(33, 30), (36, 30), (36, 33), (58, 33), (58, 37)],
                )?;
            } else if g == 3 && bit == 22 {
                run(
                    &mut b,
                    bit,
                    "hot_11",
                    &[(33, 94), (36, 94), (36, 104), (61, 104), (61, 98)],
                )?;
            }
            if !row[bit].0 {
                continue;
            }
            let z = [27, 55, 87, 119][g];
            let s = format!("s1_g{g}_b{bit}_sum");
            if g == 0 {
                run(&mut b, bit, &s, &[(48, z), (63, z), (63, 37)])?;
                if let Some(ref n) = row[bit].1 {
                    run(&mut b, bit, n, &[(45, z + 4), (60, z + 4), (60, 37)])?;
                }
            } else if g == 1 {
                run(
                    &mut b,
                    bit,
                    &s,
                    &[(48, z), (51, z), (51, 33), (58, 33), (58, 37)],
                )?;
                if let Some(ref n) = row[bit].1 {
                    run(
                        &mut b,
                        bit,
                        n,
                        &[(45, z + 4), (53, z + 4), (53, 35), (56, 35), (56, 37)],
                    )?;
                }
            } else if g == 2 {
                run(
                    &mut b,
                    bit,
                    &s,
                    &[(48, z), (53, z), (53, 100), (56, 100), (56, 98)],
                )?;
                if let Some(ref n) = row[bit].1 {
                    run(
                        &mut b,
                        bit,
                        n,
                        &[(45, z + 4), (51, z + 4), (51, 102), (59, 102), (59, 98)],
                    )?;
                }
            } else {
                run(&mut b, bit, &s, &[(48, z), (61, z), (61, 98)])?;
                if let Some(ref n) = row[bit].1 {
                    run(&mut b, bit, n, &[(45, z + 4), (63, z + 4), (63, 98)])?;
                }
            }
        }
        run(
            &mut b,
            bit,
            &format!("s2_g0_b{bit}_sum"),
            &[(60, 60), (60, 66), (66, 66), (66, 64)],
        )?;
        if let Some(ref n) = lo[bit].1 {
            run(&mut b, bit, n, &[(56, 60), (56, 68), (69, 68), (69, 64)])?;
        }
        if bit == 14 {
            run(
                &mut b,
                bit,
                "hot_7",
                &[(33, 62), (36, 62), (36, 70), (71, 70), (71, 64)],
            )?;
        }
        if hi[bit].0 {
            run(
                &mut b,
                bit,
                &format!("s2_g1_b{bit}_sum"),
                &[(59, 75), (59, 70), (71, 70), (71, 64)],
            )?;
        }
        if let Some(ref n) = hi[bit].1 {
            run(&mut b, bit, n, &[(63, 75), (63, 72), (73, 72), (73, 64)])?;
        }
        let y = bit as i32 * 2;
        let label = format!("y_{bit}");
        if wide {
            let label = format!("cpa_b{bit}_p2_p");
            for x in 69..=74 {
                b.tread_dust((x, y, 10), &label)?;
            }
            b.put((75, y - 1, 10), TREAD)?;
            b.put((75, y, 10), &repeater("west"))?;
            b.tread_dust((76, y, 10), &label)?;
            b.tile
                .outputs
                .entry("product".into())
                .or_default()
                .push((76, y, 10));
            continue;
        }
        for x in 69..=72 {
            b.tread_dust((x, y, 10), &label)?;
        }
        b.put((73, y - 1, 10), TREAD)?;
        b.put((73, y, 10), &repeater("west"))?;
        b.tread_dust((74, y, 10), &label)?;
        b.tile
            .outputs
            .entry("y".into())
            .or_default()
            .push((74, y, 10));
    }
    if sync {
        sync::retime(&mut b)?;
    }
    materialize_floors(&mut b.tile);
    Ok(b.tile)
}

pub(super) fn adder_entry(
    b: &mut Builder,
    rows: &[(bool, Option<String>)],
) -> Result<(), HdlError> {
    for (bit, (_, carry)) in rows.iter().enumerate() {
        run(
            b,
            bit,
            &format!("s3_g0_b{bit}_sum"),
            &[(117, 18), (120, 18), (120, 14), (125, 14)],
        )?;
        if let Some(n) = carry {
            run(b, bit, n, &[(117, 22), (122, 22), (122, 17), (125, 17)])?;
        }
    }
    Ok(())
}

// A glass support is necessary at the head of a dust stair, over torches,
// and where a conductive floor could couple neighboring rails. Flat stacks
// with no lateral components use colored concrete instead.
fn materialize_floors(t: &mut Tile) {
    let cells = &t.build.cells;
    let sensitive = |p: &Point| {
        cells.get(p).is_some_and(|s| {
            s.starts_with("minecraft:redstone_")
                || s.starts_with("minecraft:repeater")
                || s.starts_with("minecraft:comparator")
                || s.starts_with("minecraft:lever")
        })
    };
    let mut solid = Vec::new();
    for (&(x, y, z), block) in cells {
        if block != GLASS {
            continue;
        }
        if cells
            .get(&(x, y - 1, z))
            .is_some_and(|s| s.contains("torch"))
        {
            continue;
        }
        if [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .iter()
            .any(|(dx, dz)| sensitive(&(x + dx, y, z + dz)))
        {
            continue;
        }
        solid.push((x, y, z));
    }
    for p in solid {
        let material = match p.0 {
            ..=12 => "minecraft:blue_concrete",
            13..=17 => "minecraft:cyan_concrete",
            18..=30 => "minecraft:purple_concrete",
            31..=53 => "minecraft:orange_concrete",
            54..=64 => "minecraft:yellow_concrete",
            _ => "minecraft:lime_concrete",
        };
        t.build.cells.insert(p, material.into());
    }
}
