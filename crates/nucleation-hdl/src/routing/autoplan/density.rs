//! Physical measures for datapath placement. Coordinates are in blocks.
//! A dust trail or line of repeaters should never raise logic density.
use super::*;

#[derive(Default)]
pub(super) struct Moments {
    n: f64,
    x: f64,
    z: f64,
    r2: f64,
}

impl Moments {
    pub(super) fn of(tile: &Tile) -> Self {
        let mut m = Self::default();
        for (&(x, _, z), state) in &tile.build.cells {
            if state.starts_with("minecraft:comparator")
                || state.starts_with("minecraft:redstone_torch")
                || state.starts_with("minecraft:redstone_wall_torch")
            {
                let (x, z) = (f64::from(x), f64::from(z));
                m.n += 1.;
                m.x += x;
                m.z += z;
                m.r2 += x * x + z * z;
            }
        }
        m
    }

    fn merge(&mut self, m: &Self, origin: Point) {
        let (x, z) = (f64::from(origin.0), f64::from(origin.2));
        self.n += m.n;
        self.x += m.x + x * m.n;
        self.z += m.z + z * m.n;
        self.r2 += m.r2 + 2. * (x * m.x + z * m.z) + m.n * (x * x + z * z);
    }

    // Standard deviation of logic *positions*, not of tile counts.
    fn radius(&self) -> f64 {
        let n = self.n.max(1.);
        (self.r2 / n - (self.x / n).powi(2) - (self.z / n).powi(2))
            .max(0.)
            .sqrt()
    }
}

pub(super) fn measures(ms: &[PreparedMacro], origins: &[Point], dims: Point) -> (f64, f64) {
    let mut m = Moments::default();
    for (part, &p) in ms.iter().zip(origins) {
        m.merge(&part.logic, p);
    }
    (
        m.radius(),
        m.n / (f64::from(dims.0) * f64::from(dims.2)).max(1.),
    )
}

// For east/west columns, snap the entire column to a weighted median of
// lane offsets. This minimizes the L1 jog without reordering shared trunks.
// Leave the central envelope available to the router and bound the shift.
pub(super) fn align(
    columns: &[Vec<usize>],
    parts: &[PreparedMacro],
    buses: &[BusNetSpec],
    names: &BTreeMap<&str, usize>,
    origins: &mut [Point],
    boxes: &mut [(Point, Point)],
) {
    if parts.iter().any(|m| m.spec.fixed_origin.is_some()) {
        return;
    }
    let mut owners = vec![None; parts.len()];
    for (c, col) in columns.iter().enumerate() {
        for &i in col {
            owners[i] = Some(c);
        }
    }
    for (c, col) in columns.iter().enumerate().skip(1) {
        let mut targets = Vec::new();
        for bus in buses {
            if bus.mode == BusRouteMode::VerticalControl {
                continue;
            }
            let f = names[bus.from_inst.as_str()];
            let t = names[bus.to_inst.as_str()];
            if owners[f].is_none() || owners[t].is_none() || owners[f] == owners[t] {
                continue;
            }
            let sign = if owners[t] == Some(c) {
                1
            } else if owners[f] == Some(c) {
                -1
            } else {
                continue;
            };
            let src = &parts[f].tile.outputs[&bus.from_port];
            let dst = &parts[t].tile.inputs[&bus.to_port];
            let width = bus.slice_width.unwrap_or(src.len() - bus.src_offset);
            if width < 2 {
                continue;
            }
            let a = infer_output_dir(
                &parts[f].tile,
                src,
                (parts[f].local_min, parts[f].local_max),
            );
            let b = infer_input_info(&parts[t].tile, dst).entry_dir;
            if a != b || !matches!(a, Dir::East | Dir::West) {
                continue;
            }
            for k in 0..width {
                let p = src[k + bus.src_offset];
                let q = dst[k + bus.dst_offset];
                let delta = (origins[f].2 + p.2 - origins[t].2 - q.2) * sign;
                targets.push((delta, u64::from(bus.weight.max(1))));
            }
        }
        targets.sort_unstable();
        let mut left = targets.iter().map(|p| p.1).sum::<u64>().div_ceil(2);
        for (shift, w) in targets {
            if w < left {
                left -= w;
                continue;
            }
            let dz = shift.clamp(-8, 8);
            for &i in col {
                origins[i].2 += dz;
                boxes[i] = world_aabb(&parts[i], origins[i]);
            }
            break;
        }
    }
}

impl AutoBoardPlanner {
    /// Place a west-fed unit north of an existing bank. Use the actual
    /// occupied Z interval of each X slice so empty corners can interlock.
    /// A one-block lateral halo and one empty row prevent dust coupling.
    /// The supplied ceiling also reserves room for horizontal bus taps.
    pub fn fit_north(bank: &Tile, child: &Tile, x: i32, ceiling: i32) -> Point {
        let mut edge = BTreeMap::new();
        for &(bx, _, bz) in bank.build.cells.keys() {
            for k in bx - 1..=bx + 1 {
                edge.entry(k)
                    .and_modify(|v: &mut i32| *v = (*v).min(bz))
                    .or_insert(bz);
            }
        }
        let z = child
            .build
            .cells
            .keys()
            .filter_map(|&(dx, _, dz)| edge.get(&(dx + x)).map(|bz| bz - dz - 2))
            .fold(ceiling, i32::min);
        (x, 0, z)
    }

    /// Fit a wire-OR contributor on the open east face of an irregular bank.
    /// Minimize its distance along the collector to the receiver and keep its
    /// entire body within the bank's Z extent. Returns None if no slot fits.
    pub fn fit_east_return(
        bank: &Tile,
        child: &Tile,
        output: &str,
        collector_x: i32,
        receiver_z: i32,
    ) -> Option<Point> {
        let &(ox, _, oz) = child.outputs.get(output)?.first()?;
        let (lo, hi) = bank.build.bounds();
        let (cl, ch) = child.build.bounds();
        let x = (collector_x - 3 - ox).min(collector_x - 2 - ch.0);
        if x + cl.0 < lo.0 {
            return None;
        }
        let mut edge = BTreeMap::new();
        for &(bx, _, bz) in bank.build.cells.keys() {
            for k in bz - 1..=bz + 1 {
                edge.entry(k)
                    .and_modify(|v: &mut i32| *v = (*v).max(bx))
                    .or_insert(bx);
            }
        }
        let mut profile = BTreeMap::new();
        for &(dx, _, dz) in child.build.cells.keys() {
            profile
                .entry(dz)
                .and_modify(|v: &mut i32| *v = (*v).min(dx))
                .or_insert(dx);
        }
        (lo.2 - cl.2..=hi.2 - ch.2)
            .filter(|z| {
                profile
                    .iter()
                    .all(|(dz, dx)| edge.get(&(z + dz)).is_none_or(|bx| x + dx >= bx + 2))
            })
            .min_by_key(|z| (z + oz).abs_diff(receiver_z))
            .map(|z| (x, 0, z))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wires_are_not_logic_and_spread_is_translation_invariant() {
        let mut tile = Tile::default();
        tile.build
            .cells
            .insert((0, 0, 0), "minecraft:comparator".into());
        tile.build
            .cells
            .insert((100, 0, 0), "minecraft:repeater".into());
        tile.build
            .cells
            .insert((101, 0, 0), "minecraft:redstone_wire".into());
        let atom = Moments::of(&tile);
        assert_eq!(atom.n, 1.);
        let mut pair = Moments::default();
        pair.merge(&atom, (-20, 0, 11));
        pair.merge(&atom, (-14, 0, 19));
        assert_eq!(pair.radius(), 5.);
    }

    #[test]
    fn sliced_datapath_snaps_to_matching_lanes_with_a_bounded_move() {
        let mut alu = Tile::default();
        alu.outputs
            .insert("y".into(), vec![(3, 0, 0), (3, 0, 2), (3, 0, 4), (3, 0, 6)]);
        let mut reg = Tile::default();
        reg.inputs.insert("d".into(), vec![(0, 0, 0), (0, 0, 2)]);
        reg.build
            .cells
            .insert((0, 0, 0), "minecraft:lever[face=wall,facing=west]".into());
        let parts = [("alu", alu), ("reg", reg)].map(|(name, tile)| PreparedMacro {
            spec: MacroSpec::new(name, Tile::default()),
            logic: Moments::of(&tile),
            tile,
            local_min: (0, 0, 0),
            local_max: (3, 0, 6),
        });
        let mut high = BusNetSpec::new("high", "alu", "y", "reg", "d").weight(3);
        high.src_offset = 2;
        let mut low = BusNetSpec::new("low", "alu", "y", "reg", "d");
        low.slice_width = Some(2);
        let buses = [high, low];
        for (initial, expected) in [(0, 4), (19, 11)] {
            let mut origins = [(0, 0, 0), (10, 0, initial)];
            let mut boxes = [((0, 0, 0), (0, 0, 0)); 2];
            align(
                &[vec![0], vec![1]],
                &parts,
                &buses,
                &BTreeMap::from([("alu", 0), ("reg", 1)]),
                &mut origins,
                &mut boxes,
            );
            assert_eq!(origins, [(0, 0, 0), (10, 0, expected)]);
            assert_eq!(boxes[1].0, origins[1]);
        }
    }
}
