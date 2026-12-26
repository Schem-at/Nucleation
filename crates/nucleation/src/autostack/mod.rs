//! Auto-stack: detect the repeating structure(s) in a build and resize them.
//!
//! A build is (locally) invariant under a lattice translation `v`; resizing
//! re-stamps its fundamental domain a different number of times along `v`. This
//! module ports the pure-voxel core: region-coverage multi-structure detection
//! and lattice-vector resizing (1D, diagonal, and 2D). Graph-based detection,
//! near-periodic/booster handling, and simulation-based verification layer on
//! top behind the `simulation` feature.
//!
//! See `docs`/the design notes for the maths. Everything here operates on a
//! `Grid` (the non-air voxels, as interned block-state ids) extracted from a
//! [`UniversalSchematic`], so it has no rendering or simulation dependencies.

use crate::universal_schematic::state_cells::PositionIndex;
use crate::{BlockState, UniversalSchematic};
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::BTreeMap;

/// Graph-based diagonal period detection (requires the redstone graph / sim).
#[cfg(feature = "simulation")]
mod graph_detect;
#[cfg(feature = "simulation")]
pub use graph_detect::{detect_structures_graph, detect_structures_graph_json};

pub type Pos = (i32, i32, i32);
pub type Vec3 = [i32; 3];

/// One detected repeating structure.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Structure {
    /// `"1d"` or `"2d"`.
    pub mode: String,
    /// One period vector for 1D, two for 2D.
    pub vectors: Vec<Vec3>,
    /// Fraction of the build locally periodic under these vectors (0..1).
    pub coverage: f32,
    /// Bounding box of the periodic region.
    pub region_min: Vec3,
    pub region_max: Vec3,
    /// Bounding box of one representative unit cell.
    pub cell_min: Vec3,
    pub cell_max: Vec3,
    /// Human-readable summary, e.g. `"2D array · Z×Y · 92% of build"`.
    pub label: String,
}

#[derive(Debug)]
pub enum AutostackError {
    NotPeriodic,
    BadUnits,
    TooLarge,
}

impl std::fmt::Display for AutostackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AutostackError::NotPeriodic => write!(f, "build is not periodic"),
            AutostackError::BadUnits => write!(f, "invalid unit count"),
            AutostackError::TooLarge => write!(f, "period or unit count is too large"),
        }
    }
}
impl std::error::Error for AutostackError {}

// ---------------------------------------------------------------------------
// grid <-> schematic
// ---------------------------------------------------------------------------
/// The non-air voxels of a build. Voxels are numbered in traversal order; all
/// per-voxel data is indexed by that number.
struct Grid<'a> {
    positions: Vec<Pos>,
    /// Index into `blocks`, per voxel.
    states: Vec<u32>,
    /// Id shared by all states with one block name, per voxel. Periodicity
    /// ignores properties, so this is what comparisons read.
    names: Vec<u32>,
    blocks: Vec<&'a BlockState>,
    index: PositionIndex,
}

impl<'a> Grid<'a> {
    fn new(s: &'a UniversalSchematic) -> Self {
        const AIR: u32 = u32::MAX;
        let cells = s.state_cells();
        let mut name_ids: FxHashMap<&str, u32> = FxHashMap::default();
        let state_names: Vec<u32> = cells
            .states
            .iter()
            .map(|b| {
                if crate::universal_schematic::is_air(b.get_name()) {
                    return AIR;
                }
                let next = name_ids.len() as u32;
                *name_ids.entry(b.get_name()).or_insert(next)
            })
            .collect();
        // Regions may overlap; as in `get_block`, the first one holding a voxel wins.
        let mut taken = cells.may_overlap().then(FxHashSet::default);
        let (mut positions, mut states, mut names) = (Vec::new(), Vec::new(), Vec::new());
        cells.for_each(|p, state| {
            let name = state_names[state as usize];
            if name != AIR && taken.as_mut().is_none_or(|taken| taken.insert(p)) {
                positions.push(p);
                states.push(state);
                names.push(name);
            }
        });
        let index = PositionIndex::new(&positions);
        Self {
            positions,
            states,
            names,
            blocks: cells.states,
            index,
        }
    }

    fn len(&self) -> usize {
        self.positions.len()
    }

    /// The voxel at `voxel + v`, if it is there and has the same block name.
    #[inline]
    fn same_at(&self, voxel: usize, v: Vec3) -> Option<usize> {
        let p = self.positions[voxel];
        let q = (
            p.0.checked_add(v[0])?,
            p.1.checked_add(v[1])?,
            p.2.checked_add(v[2])?,
        );
        let other = self.index.get(q)? as usize;
        (self.names[other] == self.names[voxel]).then_some(other)
    }
}

/// Collects `(position, state)` writes and builds the schematic in one go.
/// The palette is in first-write order, so equal inputs give equal files.
fn stamp(blocks: &[&BlockState], writes: &[(Pos, u32)], name: &str) -> UniversalSchematic {
    const UNRESOLVED: usize = usize::MAX;
    let mut out = UniversalSchematic::new(name.to_string());
    let mut lo = [i32::MAX; 3];
    let mut hi = [i32::MIN; 3];
    for &((x, y, z), _) in writes {
        for (axis, v) in [x, y, z].into_iter().enumerate() {
            lo[axis] = lo[axis].min(v);
            hi[axis] = hi[axis].max(v);
        }
    }
    if writes.is_empty() {
        return out;
    }
    let region = &mut out.default_region;
    region.recenter_if_empty_unit((lo[0], lo[1], lo[2]));
    region.ensure_bounds((lo[0], lo[1], lo[2]), (hi[0], hi[1], hi[2]));
    let mut palette = vec![UNRESOLVED; blocks.len()];
    for &((x, y, z), state) in writes {
        let slot = &mut palette[state as usize];
        if *slot == UNRESOLVED {
            *slot = region.get_or_insert_in_palette(blocks[state as usize]);
        }
        region.set_block_at_index_unchecked(*slot, x, y, z);
    }
    out
}

#[inline]
fn proj(p: Pos, v: Vec3, o: Vec3) -> i64 {
    (p.0 as i64 - o[0] as i64) * v[0] as i64
        + (p.1 as i64 - o[1] as i64) * v[1] as i64
        + (p.2 as i64 - o[2] as i64) * v[2] as i64
}

#[inline]
fn norm2(v: Vec3) -> i64 {
    v.iter().map(|&c| (c as i64).saturating_mul(c as i64)).fold(0, i64::saturating_add)
}

fn grid_origin(grid: &Grid) -> Vec3 {
    let mut o = [i32::MAX; 3];
    for &(x, y, z) in &grid.positions {
        o[0] = o[0].min(x);
        o[1] = o[1].min(y);
        o[2] = o[2].min(z);
    }
    o
}

// ---------------------------------------------------------------------------
// region-coverage multi-structure detection
// ---------------------------------------------------------------------------
/// A subset of a grid's voxels.
struct VoxelSet {
    member: Vec<bool>,
    len: usize,
}

impl VoxelSet {
    fn new(member: Vec<bool>) -> Self {
        let len = member.iter().filter(|&&m| m).count();
        Self { member, len }
    }

    fn intersection(&self, other: &Self) -> Self {
        Self::new(self.member.iter().zip(&other.member).map(|(&a, &b)| a && b).collect())
    }
}

/// Voxels locally periodic under `v`: a +v or -v translate exists and matches.
fn region_set(grid: &Grid, v: Vec3) -> VoxelSet {
    let mut member = vec![false; grid.len()];
    // Each matching pair puts both of its ends in the set.
    for voxel in 0..grid.len() {
        if let Some(other) = grid.same_at(voxel, v) {
            member[voxel] = true;
            member[other] = true;
        }
    }
    VoxelSet::new(member)
}

fn axis_vec(ax: usize, t: i32) -> Vec3 {
    let mut v = [0, 0, 0];
    v[ax] = t;
    v
}

/// `(T, region)` maximising local-periodicity coverage along `ax`.
fn best_axis(grid: &Grid, ax: usize, tmax: i32) -> (i32, VoxelSet) {
    let mut best = (2, VoxelSet::new(vec![false; grid.len()]));
    for t in 2..=tmax {
        let r = region_set(grid, axis_vec(ax, t));
        if r.len > best.1.len {
            best = (t, r);
        }
    }
    best
}

fn bbox_of(grid: &Grid, member: impl Fn(usize) -> bool) -> (Vec3, Vec3) {
    let mut mn = [i32::MAX; 3];
    let mut mx = [i32::MIN; 3];
    for (_, &(x, y, z)) in grid.positions.iter().enumerate().filter(|(i, _)| member(*i)) {
        mn[0] = mn[0].min(x);
        mn[1] = mn[1].min(y);
        mn[2] = mn[2].min(z);
        mx[0] = mx[0].max(x);
        mx[1] = mx[1].max(y);
        mx[2] = mx[2].max(z);
    }
    (mn, mx)
}

/// One repeating cell near the region centre: one period along each periodic
/// axis, full extent along non-periodic axes.
fn unit_bbox(vectors: &[Vec3], rmn: Vec3, rmx: Vec3) -> (Vec3, Vec3) {
    let mut umn = rmn;
    let mut umx = rmx;
    for v in vectors {
        let ax = (0..3).find(|&i| v[i] != 0).unwrap();
        let t = v[ax].abs();
        let ctr = (rmn[ax] + rmx[ax]) / 2;
        let start = rmn[ax] + ((ctr - rmn[ax]) / t) * t;
        umn[ax] = start;
        umx[ax] = (start + t - 1).min(rmx[ax]);
    }
    (umn, umx)
}

fn label_of(mode: &str, axes: &[usize], coverage: f32) -> String {
    let axs: Vec<&str> = axes.iter().map(|&a| ["X", "Y", "Z"][a]).collect();
    let kind = if mode == "2d" { "2D array" } else { "1D run" };
    format!(
        "{} · {} · {}% of build",
        kind,
        axs.join("×"),
        (coverage * 100.0) as i32
    )
}

/// Ranked list of repeating structures, by region coverage (2D first, then 1D).
pub fn detect_structures(s: &UniversalSchematic) -> Vec<Structure> {
    detect_structures_grid(&Grid::new(s))
}

fn detect_structures_grid(grid: &Grid) -> Vec<Structure> {
    let tot = grid.len().max(1) as f32;
    let axper: Vec<(i32, VoxelSet)> = (0..3).map(|ax| best_axis(grid, ax, 10)).collect();
    let cov: Vec<f32> = (0..3).map(|ax| axper[ax].1.len as f32 / tot).collect();

    let mut structs: Vec<Structure> = Vec::new();
    let mut used = [false; 3];

    // 2D: the two highest-coverage axes whose regions overlap substantially.
    let mut cands: Vec<usize> = (0..3).filter(|&ax| cov[ax] >= 0.5).collect();
    cands.sort_by(|&a, &b| cov[b].partial_cmp(&cov[a]).unwrap());
    if cands.len() >= 2 {
        let (a, b) = (cands[0], cands[1]);
        let inter = axper[a].1.intersection(&axper[b].1);
        if inter.len as f32 / tot >= 0.35 {
            let (rmn, rmx) = bbox_of(grid, |i| inter.member[i]);
            let vecs = vec![axis_vec(a, axper[a].0), axis_vec(b, axper[b].0)];
            let (cmn, cmx) = unit_bbox(&vecs, rmn, rmx);
            let coverage = inter.len as f32 / tot;
            structs.push(Structure {
                mode: "2d".to_string(),
                vectors: vecs,
                coverage,
                region_min: rmn,
                region_max: rmx,
                cell_min: cmn,
                cell_max: cmx,
                label: label_of("2d", &[a, b], coverage),
            });
            used[a] = true;
            used[b] = true;
        }
    }
    // 1D for remaining axes with meaningful coverage.
    for ax in 0..3 {
        if used[ax] || cov[ax] < 0.15 {
            continue;
        }
        let (rmn, rmx) = bbox_of(grid, |i| axper[ax].1.member[i]);
        let vecs = vec![axis_vec(ax, axper[ax].0)];
        let (cmn, cmx) = unit_bbox(&vecs, rmn, rmx);
        structs.push(Structure {
            mode: "1d".to_string(),
            vectors: vecs,
            coverage: cov[ax],
            region_min: rmn,
            region_max: rmx,
            cell_min: cmn,
            cell_max: cmx,
            label: label_of("1d", &[ax], cov[ax]),
        });
    }
    structs.sort_by(|a, b| b.coverage.partial_cmp(&a.coverage).unwrap());
    structs
}

// ---------------------------------------------------------------------------
// lattice resize (byte-identical runs)
// ---------------------------------------------------------------------------
/// How a build decomposes into slabs along a period vector `v`: slab `k` holds
/// the voxels whose projection onto `v` falls in `[k, k + 1)` periods past
/// `phase`. Slabs are numbered from 0 at the low end; a slab may be empty.
struct Lattice {
    v: Vec3,
    origin: Vec3,
    phase: i64,
    /// First slab and length of the longest run of name-identical slabs.
    run_start: i64,
    run_len: i64,
}

fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

impl Lattice {
    /// Try every phase offset; keep the first one maximising the
    /// identical-slab run. None for an empty grid or a zero vector.
    ///
    /// Moving a voxel by `v` moves it to the next slab whatever the phase, so
    /// slab `k + 1` equals slab `k` exactly when both hold the same number of
    /// voxels and every voxel of `k` has a same-named one at `+v`. That needs
    /// two counters per projection value, gathered once for all phases.
    fn best(grid: &Grid, v: Vec3) -> Option<Self> {
        let period = norm2(v);
        if period == 0 || grid.len() == 0 {
            return None;
        }
        let origin = grid_origin(grid);
        let mut levels: Vec<(i64, usize, usize)> = (0..grid.len())
            .map(|voxel| {
                let linked = grid.same_at(voxel, v).is_some();
                (proj(grid.positions[voxel], v, origin), 1, linked as usize)
            })
            .collect();
        levels.sort_unstable_by_key(|level| level.0);
        levels.dedup_by(|next, kept| {
            let same = next.0 == kept.0;
            if same {
                kept.1 += next.1;
                kept.2 += next.2;
            }
            same
        });
        let (low, high) = (levels[0].0, levels[levels.len() - 1].0);

        let mut best = Self {
            v,
            origin,
            phase: low,
            run_start: 0,
            run_len: 0,
        };
        // Projections are multiples of gcd(v): offsets in between give the same
        // slabs. If the build is shorter than one period no slab can repeat.
        let step = gcd(gcd(v[0] as i64, v[1] as i64), v[2] as i64).abs();
        let offsets = if high - low < period { 1 } else { period / step };
        for offset in (0..offsets).map(|i| i * step) {
            let phase = low - offset;
            // (slab, voxels, linked voxels) of the previous slab.
            let mut previous: Option<(i64, usize, usize)> = None;
            let mut run = (0i64, 0i64);
            let mut longest = (0i64, 0i64);
            let mut rest = levels.as_slice();
            while let Some(first) = rest.first() {
                let slab = (first.0 - phase) / period;
                let end = rest.partition_point(|l| (l.0 - phase) / period == slab);
                let (voxels, linked) = rest[..end]
                    .iter()
                    .fold((0, 0), |acc, l| (acc.0 + l.1, acc.1 + l.2));
                rest = &rest[end..];
                let repeats = previous.is_some_and(|(k, n, all)| {
                    k + 1 == slab && n == all && n == voxels
                });
                run = if repeats { (run.0, run.1 + 1) } else { (slab, 1) };
                if run.1 > longest.1 {
                    longest = run;
                }
                previous = Some((slab, voxels, linked));
            }
            if longest.1 > best.run_len {
                (best.run_start, best.run_len) = longest;
                best.phase = phase;
            }
        }
        Some(best)
    }

    #[inline]
    fn slab_of(&self, p: Pos) -> i64 {
        (proj(p, self.v, self.origin) - self.phase) / norm2(self.v)
    }

    /// Where slab `k` lands once the run is `units` slabs long: the run's first
    /// slab is the unit cell and is repeated, its other slabs are dropped, and
    /// everything past it shifts. Spacing around the run is preserved.
    fn resized(&self, k: i64, units: usize) -> std::ops::Range<i64> {
        let units = units as i64;
        let run_end = self.run_start + self.run_len;
        if k < self.run_start {
            k..k + 1
        } else if k == self.run_start {
            k..k + units
        } else if k < run_end {
            k..k
        } else {
            let to = k - self.run_len + units;
            to..to + 1
        }
    }
}

/// `p + v * n`, or an error if that leaves the coordinate range.
fn offset(p: Pos, v: Vec3, n: i64) -> Result<Pos, AutostackError> {
    let axis = |p: i32, v: i32| {
        i64::from(v)
            .checked_mul(n)
            .and_then(|d| d.checked_add(p.into()))
            .and_then(|c| i32::try_from(c).ok())
            .ok_or(AutostackError::BadUnits)
    };
    Ok((axis(p.0, v[0])?, axis(p.1, v[1])?, axis(p.2, v[2])?))
}

/// The most block visits spent looking for the phase of one period vector.
const MAX_PHASE_WORK: i128 = 1 << 28;

/// Refuse a resize that has no unit cell to repeat, or that would not finish.
fn check_resize(grid: &Grid, periods: &[(Vec3, usize)]) -> Result<(), AutostackError> {
    if grid.len() == 0 {
        return Err(AutostackError::NotPeriodic);
    }
    let blocks = grid.len() as i128;
    let o = grid_origin(grid);
    let end = grid
        .positions
        .iter()
        .fold(o, |m, p| [m[0].max(p.0), m[1].max(p.1), m[2].max(p.2)]);
    let extent: [i128; 3] = std::array::from_fn(|k| i128::from(end[k]) - i128::from(o[k]));
    let mut size: [i128; 3] = std::array::from_fn(|k| extent[k] + 1);
    let mut copies = blocks;
    for &(v, units) in periods {
        if units == 0 {
            return Err(AutostackError::BadUnits);
        }
        let n2: i128 = v.iter().map(|&c| i128::from(c).pow(2)).sum();
        if n2 == 0 {
            return Err(AutostackError::NotPeriodic);
        }
        let max_span: i128 = v
            .iter()
            .zip(&extent)
            .map(|(&c, &e)| i128::from(c).abs() * e)
            .sum();
        let offsets = if max_span < n2 { 1 } else { n2 };
        if offsets.saturating_mul(blocks) > MAX_PHASE_WORK {
            return Err(AutostackError::TooLarge);
        }
        let extra = (units - 1) as i128;
        if extra > 0 {
            for &c in &v {
                if i128::from(c).abs().saturating_mul(extra) > i128::from(i32::MAX) {
                    return Err(AutostackError::BadUnits);
                }
            }
        }
        copies = copies.saturating_mul(units as i128);
        for (axis, &c) in size.iter_mut().zip(&v) {
            *axis += i128::from(c).abs() * extra;
        }
    }
    let limits = crate::formats::limits::DecodeLimits::default();
    if periods.iter().any(|&(_, units)| units > 1)
        && size.iter().any(|&axis| axis > limits.max_dimension as i128)
    {
        return Err(AutostackError::TooLarge);
    }
    let volume = size
        .iter()
        .fold(1i128, |all, &axis| all.saturating_mul(axis));
    if copies.max(volume) > limits.max_volume as i128 {
        return Err(AutostackError::TooLarge);
    }
    Ok(())
}

/// 1D resize: head + N copies of the unit cell + tail, stamped at `i*v`.
pub fn resize_1d(
    s: &UniversalSchematic,
    v: Vec3,
    n_units: usize,
) -> Result<UniversalSchematic, AutostackError> {
    if n_units == 0 {
        return Err(AutostackError::BadUnits);
    }
    let grid = Grid::new(s);
    check_resize(&grid, &[(v, n_units)])?;
    let lattice = Lattice::best(&grid, v).ok_or(AutostackError::NotPeriodic)?;
    let mut writes = Vec::new();
    for (&p, &state) in grid.positions.iter().zip(&grid.states) {
        let from = lattice.slab_of(p);
        for to in lattice.resized(from, n_units) {
            writes.push((offset(p, v, to - from)?, state));
        }
    }
    Ok(stamp(&grid.blocks, &writes, "resized"))
}

// ---------------------------------------------------------------------------
// 2D resize (nine-slice)
// ---------------------------------------------------------------------------
/// 2D resize: corners fixed, edges scale 1D, interior tiles 2D.
pub fn resize_2d(
    s: &UniversalSchematic,
    v1: Vec3,
    v2: Vec3,
    m1: usize,
    m2: usize,
) -> Result<UniversalSchematic, AutostackError> {
    if m1 == 0 || m2 == 0 {
        return Err(AutostackError::BadUnits);
    }
    let grid = Grid::new(s);
    check_resize(&grid, &[(v1, m1), (v2, m2)])?;
    let l1 = Lattice::best(&grid, v1).ok_or(AutostackError::NotPeriodic)?;
    let l2 = Lattice::best(&grid, v2).ok_or(AutostackError::NotPeriodic)?;

    // Voxels grouped by lattice cell (i, j).
    let mut cells: BTreeMap<(i64, i64), Vec<u32>> = BTreeMap::new();
    for (voxel, &p) in (0u32..).zip(&grid.positions) {
        let cell = (l1.slab_of(p), l2.slab_of(p));
        cells.entry(cell).or_default().push(voxel);
    }
    // With oblique vectors two cells can land on the same voxel: stamp in
    // output order so the higher cell always wins.
    let mut stamps: Vec<((i64, i64), (i64, i64))> = cells
        .keys()
        .flat_map(|&(i, j)| {
            let columns = l2.resized(j, m2);
            l1.resized(i, m1)
                .flat_map(move |to_i| columns.clone().map(move |to_j| ((to_i, to_j), (i, j))))
        })
        .collect();
    stamps.sort_unstable();

    let mut writes = Vec::new();
    for ((to_i, to_j), from) in stamps {
        for &voxel in &cells[&from] {
            let p = offset(grid.positions[voxel as usize], v1, to_i - from.0)?;
            writes.push((offset(p, v2, to_j - from.1)?, grid.states[voxel as usize]));
        }
    }
    Ok(stamp(&grid.blocks, &writes, "resized"))
}

/// JSON array of the detected structures — the binding-friendly entry point
/// (every language binding can hand this straight to its host).
pub fn detect_structures_json(s: &UniversalSchematic) -> String {
    serde_json::to_string(&detect_structures(s)).unwrap_or_else(|_| "[]".to_string())
}

/// Resize using a [`Structure`] given as JSON plus the new unit count(s).
/// `units` is `[n]` for 1D or `[n1, n2]` for 2D. Returns a new schematic.
pub fn resize_json(
    s: &UniversalSchematic,
    structure_json: &str,
    units: &[usize],
) -> Result<UniversalSchematic, String> {
    let st: Structure = serde_json::from_str(structure_json).map_err(|e| e.to_string())?;
    resize(s, &st, units).map_err(|e| e.to_string())
}

/// Resize using a detected [`Structure`]: 1D takes `units[0]`, 2D takes
/// `units[0]`×`units[1]`.
pub fn resize(
    s: &UniversalSchematic,
    st: &Structure,
    units: &[usize],
) -> Result<UniversalSchematic, AutostackError> {
    match st.mode.as_str() {
        "2d" if st.vectors.len() == 2 && units.len() >= 2 => {
            resize_2d(s, st.vectors[0], st.vectors[1], units[0], units[1])
        }
        _ if !st.vectors.is_empty() && !units.is_empty() => resize_1d(s, st.vectors[0], units[0]),
        _ => Err(AutostackError::BadUnits),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 3-wide bar repeating along X with period 2 -> detect + resize.
    fn bar(n: usize) -> UniversalSchematic {
        let mut s = UniversalSchematic::new("t".into());
        let stone = BlockState::new("minecraft:stone");
        let glass = BlockState::new("minecraft:glass");
        for i in 0..n {
            let x = (i * 2) as i32;
            s.set_block(x, 0, 0, &stone);
            s.set_block(x + 1, 0, 0, &glass);
        }
        s
    }

    #[test]
    fn detects_x_period() {
        let s = bar(6);
        let structs = detect_structures(&s);
        assert!(!structs.is_empty());
        assert_eq!(structs[0].vectors[0], [2, 0, 0]);
    }

    #[test]
    fn resize_scales_linearly() {
        let s = bar(6);
        let structs = detect_structures(&s);
        let bigger = resize(&s, &structs[0], &[10]).unwrap();
        let n = Grid::new(&bigger).len(); // non-air blocks
                                           // 10 cells * 2 blocks each = 20
        assert_eq!(n, 20);
        // and it re-detects with the same period
        let re = detect_structures(&bigger);
        assert_eq!(re[0].vectors[0], [2, 0, 0]);
    }

    #[test]
    fn impossible_resizes_are_refused() {
        let s = bar(6);
        for v in [[0, 0, 0], [i32::MAX, 0, 0], [i32::MIN; 3], [1 << 20, 0, 0]] {
            assert!(resize_1d(&s, v, 2).is_err(), "{v:?}");
            assert!(resize_2d(&s, [2, 0, 0], v, 2, 2).is_err(), "{v:?}");
        }
        for units in [0, 1 << 31, usize::MAX] {
            assert!(resize_1d(&s, [2, 0, 0], units).is_err(), "{units}");
            assert!(resize_2d(&s, [2, 0, 0], [0, 1, 0], 2, units).is_err());
        }
        let empty = UniversalSchematic::new("empty".into());
        assert!(resize_1d(&empty, [2, 0, 0], 2).is_err());
        // Stacking a one-block-high build with a gap is still fine.
        assert!(resize_1d(&s, [0, 3, 0], 4).is_ok());
    }

    #[test]
    fn identity_resize_reproduces_input() {
        let s = bar(6);
        let structs = detect_structures(&s);
        // resizing to the original run length reproduces the input exactly
        let run = &structs[0]; // 1d
                               // find the run length the resizer sees
        let run_len = Lattice::best(&Grid::new(&s), run.vectors[0]).unwrap().run_len;
        let same = resize(&s, run, &[run_len as usize]).unwrap();
        assert_eq!(cells(&same), cells(&s));
    }

    fn cells(s: &UniversalSchematic) -> std::collections::BTreeMap<Pos, String> {
        let grid = Grid::new(s);
        let state = |i: usize| grid.blocks[grid.states[i] as usize].to_string();
        (0..grid.len()).map(|i| (grid.positions[i], state(i))).collect()
    }

    /// A marker, a gap wider than the period, then the repeating run, then a
    /// second gap and marker.
    fn gapped() -> UniversalSchematic {
        let mut s = UniversalSchematic::new("gapped".into());
        s.set_block(0, 0, 0, &BlockState::new("minecraft:gold_block"));
        for i in 0..6 {
            s.set_block(9 + i * 2, 0, 0, &BlockState::new("minecraft:stone"));
            s.set_block(10 + i * 2, 0, 0, &BlockState::new("minecraft:glass"));
        }
        s.set_block(30, 0, 0, &BlockState::new("minecraft:diamond_block"));
        s
    }

    #[test]
    fn resize_keeps_gaps_around_the_run() {
        let s = gapped();
        let run = Lattice::best(&Grid::new(&s), [2, 0, 0]).unwrap().run_len as usize;
        assert_eq!(run, 6);
        assert_eq!(cells(&resize_1d(&s, [2, 0, 0], run).unwrap()), cells(&s));

        let grown = cells(&resize_1d(&s, [2, 0, 0], run + 3).unwrap());
        assert_eq!(grown[&(0, 0, 0)], "minecraft:gold_block");
        assert_eq!(grown[&(9, 0, 0)], "minecraft:stone");
        assert_eq!(grown[&(30 + 3 * 2, 0, 0)], "minecraft:diamond_block");
        assert_eq!(grown.len(), 2 + 9 * 2);
    }

    #[test]
    fn resize_2d_keeps_gaps_around_the_array() {
        let mut s = screen(6, 6);
        s.set_block(0, 0, 20, &BlockState::new("minecraft:gold_block"));
        // The marker makes the first Y slab unique, so that run is one shorter.
        let same = resize_2d(&s, [0, 2, 0], [0, 0, 2], 5, 6).unwrap();
        assert!(cells(&same) == cells(&s));
    }

    #[test]
    fn resize_rejects_empty_builds_and_zero_vectors() {
        let empty = UniversalSchematic::new("e".into());
        assert!(matches!(resize_1d(&empty, [2, 0, 0], 3), Err(AutostackError::NotPeriodic)));
        assert!(matches!(resize_1d(&bar(3), [0, 0, 0], 3), Err(AutostackError::NotPeriodic)));
        assert!(resize_2d(&bar(3), [2, 0, 0], [0, 0, 0], 3, 3).is_err());
        assert!(detect_structures(&empty).is_empty());
        // Far longer than the build: must not enumerate every phase offset.
        assert!(resize_1d(&bar(3), [i32::MAX, 0, 0], 1).is_ok());
        assert!(matches!(
            resize_1d(&bar(3), [i32::MAX, 0, 0], 3),
            Err(AutostackError::BadUnits)
        ));
    }

    #[test]
    fn resize_output_is_reproducible() {
        let s = gapped();
        let palette = |s: &UniversalSchematic| s.get_default_region_palette();
        let first = resize_1d(&s, [2, 0, 0], 9).unwrap();
        for _ in 0..10 {
            assert_eq!(palette(&resize_1d(&s, [2, 0, 0], 9).unwrap()), palette(&first));
        }
    }

    /// A 2D tiling in the Y-Z plane (period 2 in both) at x=0.
    fn screen(ny: i32, nz: i32) -> UniversalSchematic {
        let mut s = UniversalSchematic::new("screen".into());
        let stone = BlockState::new("minecraft:stone");
        let glass = BlockState::new("minecraft:glass");
        for y in 0..2 * ny {
            for z in 0..2 * nz {
                let b = if y % 2 == 0 && z % 2 == 0 {
                    &stone
                } else {
                    &glass
                };
                s.set_block(0, y, z, b);
            }
        }
        s
    }

    #[test]
    fn detects_and_resizes_2d() {
        let s = screen(6, 6);
        let structs = detect_structures(&s);
        let st = &structs[0];
        assert_eq!(st.mode, "2d");
        // resize to a 4x8 grid of cells
        let r = resize(&s, st, &[4, 8]).unwrap();
        // 4*8 cells, 2x2 each = 4 blocks/cell -> 128 non-air blocks
        assert_eq!(Grid::new(&r).len(), 4 * 8 * 4);
    }

    #[test]
    fn diagonal_resize_works() {
        // a staircase: cells step by (2,1,0)
        let mut s = UniversalSchematic::new("diag".into());
        let stone = BlockState::new("minecraft:stone");
        let glass = BlockState::new("minecraft:glass");
        for i in 0..6 {
            let (x, y) = (i * 2, i);
            s.set_block(x, y, 0, &stone);
            s.set_block(x + 1, y, 0, &glass);
        }
        // resize directly with the diagonal vector
        let r = resize_1d(&s, [2, 1, 0], 10).unwrap();
        assert_eq!(Grid::new(&r).len(), 20);
    }

    #[test]
    fn json_roundtrip() {
        let s = bar(6);
        let json = detect_structures_json(&s);
        assert!(json.contains("\"1d\""));
        let one: serde_json::Value = serde_json::from_str(&json).unwrap();
        let first = serde_json::to_string(&one[0]).unwrap();
        let r = resize_json(&s, &first, &[8]).unwrap();
        assert_eq!(Grid::new(&r).len(), 16);
    }
}
