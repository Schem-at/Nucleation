//! An occupied-section index. Rows are bit sets, not copies of block strings.
//! Hashes survive unrelated edits. Removing a boundary voxel costs at most a
//! section scan, independent of world volume.
use crate::session::{chunk_of, Workspace, WorkspaceKind};
use nucleation_hdl::hardware::Point;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::OnceLock;

fn qualified_state(state: &str) -> std::borrow::Cow<'_, str> {
    if state.is_empty() || state.split(['[', '{']).next().unwrap_or_default().contains(':') {
        state.into()
    } else {
        format!("minecraft:{state}").into()
    }
}

#[derive(Default, Clone)]
pub(crate) struct Index {
    pub chunks: BTreeMap<[i32; 3], Section>,
    pub count: usize,
    extent: OnceLock<Option<([i32; 3], [i32; 3])>>,
}
#[derive(Clone)]
pub(crate) struct Section {
    rows: [u16; 256],
    count: usize,
    lo: [i32; 3],
    hi: [i32; 3],
    hash: OnceLock<String>,
}
impl Default for Section {
    fn default() -> Self {
        Self {
            rows: [0; 256],
            count: 0,
            lo: [i32::MAX; 3],
            hi: [i32::MIN; 3],
            hash: OnceLock::new(),
        }
    }
}
impl Section {
    fn extend(&mut self, p: [i32; 3]) {
        for (i, n) in p.into_iter().enumerate() {
            self.lo[i] = self.lo[i].min(n);
            self.hi[i] = self.hi[i].max(n);
        }
    }
    pub fn points(&self, c: [i32; 3]) -> impl Iterator<Item = Point> + '_ {
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, v)| **v != 0)
            .flat_map(move |(i, &bits)| {
                let mut bits = bits;
                std::iter::from_fn(move || {
                    if bits == 0 {
                        return None;
                    }
                    let x = bits.trailing_zeros() as i32;
                    bits &= bits - 1;
                    Some((
                        c[0] * 16 + x,
                        c[1] * 16 + (i / 16) as i32,
                        c[2] * 16 + (i % 16) as i32,
                    ))
                })
            })
    }
    pub fn contains(&self, p: Point) -> bool {
        self.rows[((p.1 & 15) * 16 + (p.2 & 15)) as usize] & (1 << (p.0 & 15)) != 0
    }
}
impl Index {
    fn build(w: &Workspace) -> Self {
        let mut idx = Self::default();
        if let Some(h) = w.hdl.as_ref().filter(|_| w.kind == WorkspaceKind::Hdl) {
            for &p in h.router.tile.build.cells.keys() {
                idx.update(p, true)
            }
        } else {
            for (p, b) in w.schematic.iter_blocks() {
                if b.name.as_str() != "minecraft:air" {
                    idx.update((p.x, p.y, p.z), true)
                }
            }
        }
        idx
    }
    pub fn update(&mut self, p: Point, on: bool) {
        if let Some(c) = self.update_bits(p, on) {
            self.repair_section(c);
        }
    }

    // A boundary removal may shrink a section. Defer rescanning its rows
    // until all writes in the batch have been applied.
    fn update_bits(&mut self, p: Point, on: bool) -> Option<[i32; 3]> {
        let (x, y, z) = p;
        let c = chunk_of(x, y, z);
        if !on && !self.chunks.contains_key(&c) {
            return None;
        }
        let s = self.chunks.entry(c).or_default();
        s.hash.take();
        if s.contains(p) == on {
            return None;
        }
        self.extent.take();
        s.rows[((y & 15) * 16 + (z & 15)) as usize] ^= 1 << (x & 15);
        if on {
            s.count += 1;
            self.count += 1;
            s.extend([x, y, z]);
            return None;
        }
        self.count -= 1;
        s.count -= 1;
        if s.count == 0 {
            self.chunks.remove(&c);
        } else if [x, y, z]
            .iter()
            .enumerate()
            .any(|(i, &v)| s.lo[i] == v || s.hi[i] == v)
        {
            return Some(c);
        }
        None
    }

    fn repair_section(&mut self, c: [i32; 3]) {
        let Some(s) = self.chunks.get_mut(&c) else { return };
        let mut ext = Section::default();
        for (a, b, d) in s.points(c) {
            ext.extend([a, b, d])
        }
        s.lo = ext.lo;
        s.hi = ext.hi;
    }
    pub fn bounds(&self) -> Option<([i32; 3], [i32; 3])> {
        *self.extent.get_or_init(|| {
            let mut ext = Section::default();
            for s in self.chunks.values() {
                ext.extend(s.lo);
                ext.extend(s.hi)
            }
            (self.count != 0).then_some((ext.lo, ext.hi))
        })
    }
    pub fn json(&self, w: &Workspace) -> Value {
        let chunks: Vec<_> = self
            .chunks
            .iter()
            .map(|(&c, s)| {
                let hash = s.hash.get_or_init(|| {
                    let mut h = Sha256::new();
                    let mut coords: Vec<_> = s.points(c).collect();
                    coords.sort_unstable();
                    for (x, y, z) in coords {
                        if let Some(st) = w.cell_state(x, y, z, false) {
                            for n in [x, y, z] {
                                h.update(n.to_le_bytes())
                            }
                            h.update(st.as_bytes());
                            h.update([0]);
                        }
                    }
                    format!("{:x}", h.finalize())[..16].to_owned()
                });
                json!({"chunk":c,"hash":hash,"blocks":s.count})
            })
            .collect();
        json!({"workspace":w.id,"revision":w.revision,"chunks":chunks,"chunkCount":chunks.len(),"totalBlocks":self.count,"liveSim":false})
    }
}
impl Workspace {
    /// Keep the edit log and an already-materialized chunk index in sync with
    /// the final state, including repeated writes to the same point.
    fn track_write(&mut self, p: Point) {
        if self.index.get().is_some() {
            let on = self.cell_state(p.0, p.1, p.2, false).is_some();
            self.index.get_mut().unwrap().update(p, on);
        }
        self.writes.insert(p);
    }

    /// Batch the actual region writes too. In particular, repairing tight bounds
    /// once per boundary voxel makes clearing a floor quadratic.
    pub(crate) fn put_many<'a>(
        &mut self,
        edits: impl IntoIterator<Item = (Point, &'a str)>,
    ) -> Result<(), String> {
        let mut points = Vec::new();
        let mut indices = Vec::new();
        let mut palette = Vec::new();
        let mut by_state = std::collections::HashMap::new();
        for (p, state) in edits {
            if self.kind == WorkspaceKind::Hdl {
                self.put(p, state)?;
                continue;
            }
            let i = *by_state.entry(state).or_insert_with(|| {
                palette.push(qualified_state(state));
                (palette.len() - 1) as u32
            });
            points.push(p);
            indices.push(i);
        }
        if points.is_empty() {
            return Ok(());
        }
        if points.len() == 1 {
            return self.put(points[0], &palette[0]);
        }
        // Simulation must observe every preceding placement in order.
        if palette.iter().any(|s| s.contains("simulate")) {
            for (p, i) in points.into_iter().zip(indices) {
                self.put(p, &palette[i as usize])?;
            }
            return Ok(());
        }
        let (mut lo, mut hi) = (points[0], points[0]);
        for p in &points {
            lo = (lo.0.min(p.0), lo.1.min(p.1), lo.2.min(p.2));
            hi = (hi.0.max(p.0), hi.1.max(p.1), hi.2.max(p.2));
        }
        self.check_growth(lo, hi)?;
        let states: Vec<&str> = palette.iter().map(|s| s.as_ref()).collect();
        self.schematic.set_blocks_indexed(&points, &indices, &states)?;
        if self.index.get().is_some() {
            let mut dirty = std::collections::BTreeSet::new();
            for &p in &points {
                let on = self.cell_state(p.0, p.1, p.2, false).is_some();
                if let Some(c) = self.index.get_mut().unwrap().update_bits(p, on) {
                    dirty.insert(c);
                }
            }
            for c in dirty {
                self.index.get_mut().unwrap().repair_section(c);
            }
        }
        self.writes.extend(points);
        Ok(())
    }

    // Standalone workspaces allow public, untracked schematic edits.
    pub(crate) fn with_index<R>(&self, f: impl FnOnce(&Index) -> R) -> R {
        if self.managed {
            f(self.index.get_or_init(|| Index::build(self)))
        } else {
            f(&Index::build(self))
        }
    }
    /// Refuse writes that would stretch the dense region past the size a
    /// schematic file may have. Two blocks at opposite world corners would
    /// otherwise ask the allocator for the whole box between them.
    fn check_growth(&self, lo: Point, hi: Point) -> Result<(), String> {
        crate::domains::check_world(lo)?;
        crate::domains::check_world(hi)?;
        let bounds = self.schematic.get_bounding_box();
        if bounds.contains(lo) && bounds.contains(hi) {
            return Ok(());
        }
        let span = |lo: i32, hi: i32, min: i32, max: i32| {
            i64::from(hi.max(max)) - i64::from(lo.min(min)) + 1
        };
        let size = (
            span(lo.0, hi.0, bounds.min.0, bounds.max.0),
            span(lo.1, hi.1, bounds.min.1, bounds.max.1),
            span(lo.2, hi.2, bounds.min.2, bounds.max.2),
        );
        nucleation::formats::limits::DecodeLimits::default()
            .check_dimensions(size)
            .map(drop)
            .map_err(|e| {
                format!(
                    "placing blocks at {lo:?}..{hi:?} would grow the schematic to {}x{}x{}: {e}",
                    size.0, size.1, size.2
                )
            })
    }

    pub(crate) fn put(&mut self, p: Point, state: &str) -> Result<(), String> {
        let (x, y, z) = p;
        if self.kind == WorkspaceKind::Hdl {
            let cells = &mut self
                .hdl
                .as_mut()
                .ok_or("missing HDL state")?
                .router
                .tile
                .build
                .cells;
            if state == "air" || state == "minecraft:air" {
                cells.remove(&p);
            } else {
                cells.insert(p, state.into());
            }
        } else {
            self.check_growth(p, p)?;
            self.schematic
                .set_block_from_string(x, y, z, &qualified_state(state))
                .map_err(|e| format!("set {p:?}: {e}"))?;
        }
        self.track_write(p);
        Ok(())
    }
    pub(crate) fn visit_box(&self, a: Point, b: Point, mut f: impl FnMut(Point, String)) {
        let lo = chunk_of(a.0, a.1, a.2);
        let hi = chunk_of(b.0, b.1, b.2);
        let mut visit = |p: Point| {
            if let Some(state) = self.cell_state(p.0, p.1, p.2, false) {
                f(p, state)
            }
        };
        if lo == hi {
            for x in a.0..=b.0 {
                for y in a.1..=b.1 {
                    for z in a.2..=b.2 {
                        visit((x, y, z))
                    }
                }
            }
            return;
        }
        self.with_index(|index| {
            for (&c, s) in index.chunks.range(lo..=hi) {
                if c[1] < lo[1] || c[1] > hi[1] || c[2] < lo[2] || c[2] > hi[2] {
                    continue;
                }
                for p in s.points(c) {
                    if p.0 >= a.0
                        && p.1 >= a.1
                        && p.2 >= a.2
                        && p.0 <= b.0
                        && p.1 <= b.1
                        && p.2 <= b.2
                    {
                        visit(p)
                    }
                }
            }
        });
    }
}

impl Workspace {
    /// NCS1, LE u64 revision, u32 palette byte length, JSON palette of
    /// (name,properties) pairs, then LE u16 (start,run length,palette index).
    /// Empty spans are implicit air. Rows run X fastest, then Z, then Y.
    pub fn chunk_binary(&self, c: [i32; 3], live: bool) -> Vec<u8> {
        let mut ids = BTreeMap::new();
        let mut palette = Vec::new();
        let mut cells = [0u16; 4096];
        let mut put = |(x, y, z): Point, state: String| {
            let i = ((y & 15) * 256 + (z & 15) * 16 + (x & 15)) as usize;
            cells[i] = *ids.entry(state.clone()).or_insert_with(|| {
                palette.push(crate::session::parse_block_state_parts(&state));
                palette.len() as u16
            });
        };
        if live {
            for (p, b) in self.chunk_cells(c[0], c[1], c[2], true) {
                put(p, b)
            }
        } else {
            self.with_index(|i| {
                if let Some(section) = i.chunks.get(&c) {
                    for p in section.points(c) {
                        if let Some(b) = self.cell_state(p.0, p.1, p.2, false) {
                            put(p, b)
                        }
                    }
                }
            })
        }
        let mut out = b"NCS1".to_vec();
        out.extend(self.revision.to_le_bytes());
        let bytes = serde_json::to_vec(&palette).unwrap();
        out.extend((bytes.len() as u32).to_le_bytes());
        out.extend(bytes);
        let mut i = 0;
        while i < 4096 {
            let start = i;
            let v = cells[i];
            while i < 4096 && cells[i] == v {
                i += 1
            }
            if v > 0 {
                for n in [start as u16, (i - start) as u16, v - 1] {
                    out.extend(n.to_le_bytes());
                }
            }
        }
        out
    }
}
