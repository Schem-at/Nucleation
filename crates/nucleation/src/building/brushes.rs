use crate::blockpedia::color::block_palettes::BlockFilter;
use crate::blockpedia::{all_blocks, BlockFacts, ExtendedColorData};
use crate::BlockState;
use std::sync::{Arc, OnceLock};

pub struct PaletteBuilder {
    filter: BlockFilter,
    // Color-logic constraints, judged from each block's measured texture
    // color (Oklab). None = unconstrained.
    min_lightness: Option<f32>,
    max_lightness: Option<f32>,
    max_chroma: Option<f32>,
    near_color: Option<(ExtendedColorData, f32)>,
}

impl Default for PaletteBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl PaletteBuilder {
    pub fn new() -> Self {
        Self {
            filter: BlockFilter::default(),
            min_lightness: None,
            max_lightness: None,
            max_chroma: None,
            near_color: None,
        }
    }

    /// Keep only blocks whose measured Oklab lightness L is in
    /// `[min, max]` (0.0 = black, 1.0 = white).
    pub fn lightness_between(mut self, min: f32, max: f32) -> Self {
        self.min_lightness = Some(min);
        self.max_lightness = Some(max);
        self
    }

    /// Keep only blocks whose measured Oklab chroma (distance from the
    /// neutral axis) is at most `max` — small values mean gray/neutral.
    /// The grayscale preset uses 0.022.
    pub fn chroma_below(mut self, max: f32) -> Self {
        self.max_chroma = Some(max);
        self
    }

    /// Keep only blocks whose measured color is within `max_distance`
    /// (Oklab) of the given RGB. ~0.05 is "same color family",
    /// ~0.15 is generous.
    pub fn color_near(mut self, r: u8, g: u8, b: u8, max_distance: f32) -> Self {
        self.near_color = Some((ExtendedColorData::from_rgb(r, g, b), max_distance));
        self
    }

    pub fn exclude_falling(mut self) -> Self {
        self.filter.exclude_falling = true;
        self
    }

    pub fn exclude_tile_entities(mut self) -> Self {
        self.filter.exclude_tile_entities = true;
        self
    }

    pub fn full_blocks_only(mut self) -> Self {
        self.filter.full_blocks_only = true;
        self
    }

    pub fn exclude_needs_support(mut self) -> Self {
        self.filter.exclude_needs_support = true;
        self
    }

    pub fn exclude_transparent(mut self) -> Self {
        self.filter.exclude_transparent = true;
        self
    }

    pub fn exclude_light_sources(mut self) -> Self {
        self.filter.exclude_light_sources = true;
        self
    }

    pub fn survival_obtainable_only(mut self) -> Self {
        self.filter.survival_obtainable_only = true;
        self
    }

    pub fn exclude_keyword(mut self, keyword: &str) -> Self {
        self.filter.exclude_patterns.push(keyword.to_string());
        self
    }

    pub fn include_keyword(mut self, keyword: &str) -> Self {
        self.filter.include_patterns.push(keyword.to_string());
        self
    }

    /// Require a vanilla block tag (`minecraft:wool` or short `wool`,
    /// nested paths like `mineable/pickaxe` too). Repeatable — a block
    /// must carry ALL required tags (AND semantics).
    pub fn tag(mut self, tag: &str) -> Self {
        self.filter.required_tags.push(tag.to_string());
        self
    }

    /// Exclude blocks carrying a vanilla block tag (any listed tag
    /// disqualifies). Repeatable.
    pub fn exclude_tag(mut self, tag: &str) -> Self {
        self.filter.excluded_tags.push(tag.to_string());
        self
    }

    /// Keep only blocks of an official definition kind (`minecraft:stair`
    /// or short `stair`; plain full blocks are `minecraft:block`).
    /// Repeatable — a block matching ANY listed kind passes (OR semantics).
    pub fn kind(mut self, kind: &str) -> Self {
        self.filter.kinds.push(kind.to_string());
        self
    }

    pub fn build(self) -> BlockPalette {
        let (min_l, max_l) = (self.min_lightness, self.max_lightness);
        let max_c = self.max_chroma;
        let near = self.near_color;
        let filter = self.filter;
        BlockPalette::new_filtered(|f| {
            if !is_buildable(f) || !filter.allows_block(f) {
                return false;
            }
            let Some(c) = &f.extras.color else {
                return false;
            };
            let ok = c.to_extended();
            let l = ok.oklab[0];
            if min_l.is_some_and(|m| l < m) || max_l.is_some_and(|m| l > m) {
                return false;
            }
            if max_c.is_some_and(|m| (ok.oklab[1].powi(2) + ok.oklab[2].powi(2)).sqrt() > m) {
                return false;
            }
            if let Some((target, dist)) = &near {
                if ok.distance_oklab(target) > *dist {
                    return false;
                }
            }
            true
        })
    }
}

/// An entry's index and its distance to the target.
type Match = (usize, f32);

/// Oklab colors in groups of eight, one array per component, so a whole group's
/// distances to a target compute in a few vector instructions.
struct Swatches(Vec<[[f32; Self::LANES]; 3]>);

impl Swatches {
    const LANES: usize = 8;

    fn new(blocks: &[(ExtendedColorData, String)]) -> Self {
        Self(
            blocks
                .chunks(Self::LANES)
                .map(|group| {
                    // Unused lanes are infinitely far from every target.
                    let mut lanes = [[f32::INFINITY; Self::LANES]; 3];
                    for (lane, (color, _)) in group.iter().enumerate() {
                        for (axis, values) in lanes.iter_mut().enumerate() {
                            values[lane] = color.oklab[axis];
                        }
                    }
                    lanes
                })
                .collect(),
        )
    }

    /// Visit `(index, distance)` in index order, leaving out groups in which
    /// nothing is nearer than `limit`. `visit` returns the new limit.
    #[inline(always)]
    fn scan(&self, target: [f32; 3], mut visit: impl FnMut(usize, f32) -> f32) {
        let mut limit = f32::MAX;
        for (group, [l, a, b]) in self.0.iter().enumerate() {
            let mut distances = [0.0f32; Self::LANES];
            let mut nearer = false;
            for i in 0..Self::LANES {
                let (dl, da, db) = (target[0] - l[i], target[1] - a[i], target[2] - b[i]);
                distances[i] = (dl * dl + da * da + db * db).sqrt();
                nearer |= distances[i] < limit;
            }
            if nearer {
                for (i, &distance) in distances.iter().enumerate() {
                    limit = visit(group * Self::LANES + i, distance);
                }
            }
        }
    }

    /// The nearest color; the first of equally near ones.
    fn nearest(&self, target: [f32; 3]) -> Option<usize> {
        let mut best = (None, f32::MAX);
        self.scan(target, |i, distance| {
            if distance < best.1 {
                best = (Some(i), distance);
            }
            best.1
        });
        best.0
    }

    /// The two nearest colors as `(index, distance)`, nearest first. A missing
    /// one has distance `f32::MAX`.
    fn nearest_two(&self, target: [f32; 3]) -> [(usize, f32); 2] {
        let [mut first, mut second] = [(0, f32::MAX); 2];
        self.scan(target, |i, distance| {
            if distance < first.1 {
                second = first;
                first = (i, distance);
            } else if distance < second.1 {
                second = (i, distance);
            }
            second.1
        });
        [first, second]
    }
}

/// A palette of blocks used for color matching
pub struct BlockPalette {
    blocks: Vec<(ExtendedColorData, String)>,
    /// `blocks`' colors, laid out for searching.
    swatches: Swatches,
    /// `blocks` as placeable states; cloning one does not allocate.
    states: Vec<BlockState>,
    /// When set, brush snapping uses ordered (Bayer 4x4) dithering between
    /// the two nearest blocks instead of a hard nearest pick.
    dither: bool,
}

/// Definition kinds of technical blocks that carry a color in blockpedia's
/// texture-derived data but are not placeable building blocks — they must
/// never win a nearest-color match (a blue gradient snapping to
/// nether_portal is wrong).
///
/// Derived from the official `definition.type` kinds instead of the old
/// hardcoded 14-id list: those ids map 1:1 onto these 13 kinds (water and
/// lava share `minecraft:liquid`) and no other block carries any of them,
/// so the kind check is exactly equivalent today while staying correct
/// when a data refresh adds new blocks of these technical kinds.
const NON_BUILDABLE_KINDS: &[&str] = &[
    "minecraft:liquid",
    "minecraft:fire",
    "minecraft:soul_fire",
    "minecraft:nether_portal",
    "minecraft:end_portal",
    "minecraft:end_gateway",
    "minecraft:bubble_column",
    "minecraft:moving_piston",
    "minecraft:piston_head",
    "minecraft:frosted_ice",
    "minecraft:light",
    "minecraft:redstone_wire",
    "minecraft:tripwire",
];

/// True for blocks that may appear in palettes (see [`NON_BUILDABLE_KINDS`]).
fn is_buildable(facts: &BlockFacts) -> bool {
    !NON_BUILDABLE_KINDS.contains(&facts.kind())
}

impl BlockPalette {
    fn from_entries(blocks: Vec<(ExtendedColorData, String)>, dither: bool) -> Self {
        Self {
            swatches: Swatches::new(&blocks),
            states: blocks
                .iter()
                .map(|(_, id)| BlockState::new(id.as_str()))
                .collect(),
            blocks,
            dither,
        }
    }

    /// Opaque building blocks plus full glass blocks. Pair with `for_material`
    /// so a close colour never substitutes glass for an opaque surface.
    pub fn new_materials() -> Self {
        let mut blocks = Self::new_solid().blocks;
        for facts in all_blocks().filter(|f| f.is_glass()) {
            if let Some(color) = &facts.extras.color {
                blocks.push((color.to_extended(), facts.id.to_string()));
            }
        }
        Self::from_entries(blocks, false)
    }

    /// Restrict matching (including dithering) to the requested surface type.
    /// Never adds blocks or falls back to the opposite material. Callers can
    /// detect an empty result and explain which palette choice is missing.
    pub fn for_material(&self, translucent: bool) -> Self {
        let mut blocks: Vec<_> = self
            .blocks
            .iter()
            .filter(|(_, id)| {
                crate::blockpedia::get_block(id).is_some_and(|f| {
                    if translucent {
                        f.is_glass()
                    } else {
                        !f.transparent
                    }
                })
            })
            .map(|(color, id)| {
                let color = if translucent && id == "minecraft:glass" {
                    ExtendedColorData::from_rgb(255, 255, 255)
                } else {
                    *color
                };
                (color, id.clone())
            })
            .collect();
        if translucent {
            // Neutral white is clear glass, even if white stained glass has
            // the same measured colour and appeared earlier in a custom list.
            blocks.sort_by_key(|(_, id)| id != "minecraft:glass");
        }
        Self::from_entries(blocks, self.dither)
    }

    /// Every colored block except the technical non-buildables
    /// (portals, fluids, fire, piston internals, ...).
    pub fn new_all() -> Self {
        Self::new_filtered(is_buildable)
    }

    pub fn builder() -> PaletteBuilder {
        PaletteBuilder::new()
    }

    /// Create a palette using a blockpedia BlockFilter (technical
    /// non-buildables are always excluded, whatever the filter says).
    pub fn new_from_filter(filter: BlockFilter) -> Self {
        Self::new_filtered(|f| is_buildable(f) && filter.allows_block(f))
    }

    /// Create a palette containing only solid blocks (no transparent, gravity, etc.)
    pub fn new_solid() -> Self {
        Self::new_from_filter(BlockFilter::solid_blocks_only())
    }

    /// Create a palette containing only structural blocks (conservative set)
    pub fn new_structural() -> Self {
        Self::new_from_filter(BlockFilter::structural_blocks_only())
    }

    /// Create a palette containing decorative blocks (allows stairs/slabs but no tile entities)
    pub fn new_decorative() -> Self {
        Self::new_from_filter(BlockFilter::decorative_blocks())
    }

    pub fn new_filtered<F>(filter: F) -> Self
    where
        F: Fn(&BlockFacts) -> bool,
    {
        let mut blocks = Vec::new();
        for facts in all_blocks() {
            if let Some(c) = &facts.extras.color {
                if filter(facts) {
                    blocks.push((c.to_extended(), facts.id.to_string()));
                }
            }
        }
        Self::from_entries(blocks, false)
    }

    /// Create a palette containing only concrete blocks (full cubes: not
    /// powder, slabs or stairs)
    pub fn new_concrete() -> Self {
        Self::new_filtered(|f| f.has_tag("concrete") && f.is_full_cube())
    }

    /// Create a palette containing only wool blocks (full cubes: not slabs
    /// or stairs)
    pub fn new_wool() -> Self {
        Self::new_filtered(|f| f.has_tag("wool") && f.is_full_cube())
    }

    /// Create a palette containing only terracotta blocks
    pub fn new_terracotta() -> Self {
        Self::new_filtered(|f| f.has_tag("terracotta"))
    }

    /// Create a palette of genuinely gray blocks: opaque full cubes whose
    /// texture-averaged color is near-neutral (low Oklab chroma). Judged
    /// from the measured color data rather than block names — the old
    /// substring match ("stone", "white", ...) caught cream sandstones,
    /// patterned glazed terracottas, and stained glass while missing
    /// neutral blocks with other names.
    pub fn new_grayscale() -> Self {
        Self::new_filtered(|f| {
            if !f.is_full_cube() || f.transparent || f.has_tag("glazed_terracotta") {
                return false;
            }
            match &f.extras.color {
                Some(c) => {
                    let ok = c.to_extended().oklab;
                    (ok[1] * ok[1] + ok[2] * ok[2]).sqrt() < 0.022
                }
                None => false,
            }
        })
    }

    /// Create a palette of the planks family — a natural light→dark wood
    /// ramp for gradients.
    pub fn new_wood() -> Self {
        Self::new_filtered(|f| f.has_tag("planks") || f.id == "minecraft:bamboo_mosaic")
    }

    /// Raw `(color, block_id)` entries for fast bulk color quantizers.
    pub fn entries(&self) -> &[(ExtendedColorData, String)] {
        &self.blocks
    }

    /// A copy of this palette with the blocks reordered by perceptual
    /// lightness (Oklab L, dark → light) — turns unordered sets like wool
    /// or concrete into ready-to-index ramps.
    pub fn sorted_by_lightness(&self) -> Self {
        let mut blocks = self.blocks.clone();
        blocks.sort_by(|a, b| {
            a.0.oklab[0]
                .partial_cmp(&b.0.oklab[0])
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        Self::from_entries(blocks, false)
    }

    /// Sample an N-step color gradient from `start` to `end` (Oklab
    /// interpolation), snapping every step to this palette's closest block.
    /// Returns exactly `steps` ids (consecutive entries may repeat when the
    /// palette is coarse); empty when the palette is empty.
    pub fn gradient_ids(
        &self,
        start: (u8, u8, u8),
        end: (u8, u8, u8),
        steps: usize,
    ) -> Vec<String> {
        let a = ExtendedColorData::from_rgb(start.0, start.1, start.2);
        let b = ExtendedColorData::from_rgb(end.0, end.1, end.2);
        (0..steps)
            .filter_map(|i| {
                let t = if steps <= 1 {
                    0.0
                } else {
                    i as f32 / (steps as f32 - 1.0)
                };
                let mut c = a;
                c.oklab = [
                    a.oklab[0] + (b.oklab[0] - a.oklab[0]) * t,
                    a.oklab[1] + (b.oklab[1] - a.oklab[1]) * t,
                    a.oklab[2] + (b.oklab[2] - a.oklab[2]) * t,
                ];
                self.find_closest(&c)
            })
            .collect()
    }

    /// Sample an Oklab gradient using the measured texture colors of two
    /// block ids as endpoints. Returns `None` when either block is unknown or
    /// has no measured color.
    pub fn gradient_ids_between_blocks(
        &self,
        start_block: &str,
        end_block: &str,
        steps: usize,
    ) -> Option<Vec<String>> {
        let color_of = |id: &str| {
            all_blocks()
                .find(|facts| facts.id == id)
                .and_then(|facts| facts.extras.color.as_ref().map(|color| color.rgb))
        };
        Some(self.gradient_ids(
            color_of(start_block)?.into(),
            color_of(end_block)?.into(),
            steps,
        ))
    }

    /// Choose exactly `steps` DISTINCT blocks from this palette forming the
    /// smoothest ramp from `start` to `end` (unlike [`Self::gradient_ids`],
    /// which snaps per-step and may repeat blocks). The line is interpolated
    /// in Oklab; blocks are assigned to the evenly spaced targets by a
    /// monotonic minimum-cost matching over their projections onto the
    /// line, so off-hue blocks are naturally penalized and the result
    /// stays ordered. Returns `None` when the palette has fewer than
    /// `steps` distinct blocks (or `steps` is 0).
    pub fn ramp_ids(
        &self,
        start: (u8, u8, u8),
        end: (u8, u8, u8),
        steps: usize,
    ) -> Option<Vec<String>> {
        if steps == 0 || self.blocks.len() < steps {
            return None;
        }
        let a = ExtendedColorData::from_rgb(start.0, start.1, start.2).oklab;
        let b = ExtendedColorData::from_rgb(end.0, end.1, end.2).oklab;

        // Candidates sorted by projection along the a->b line.
        let axis = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let axis_len_sq = axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2];
        if axis_len_sq < 1e-9 {
            return None; // degenerate: start == end
        }
        let mut cands: Vec<(f32, usize)> = self
            .blocks
            .iter()
            .enumerate()
            .map(|(idx, (c, _))| {
                let d = [c.oklab[0] - a[0], c.oklab[1] - a[1], c.oklab[2] - a[2]];
                let t = (d[0] * axis[0] + d[1] * axis[1] + d[2] * axis[2]) / axis_len_sq;
                (t, idx)
            })
            .collect();
        cands.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));

        // dp[i][j]: min cost assigning targets 0..i using sorted candidates 0..j,
        // with target i-1 -> candidate j-1 monotonically.
        let n = cands.len();
        let cost = |target: usize, cand: usize| -> f32 {
            let t = target as f32 / (steps as f32 - 1.0).max(1.0);
            let goal = [a[0] + axis[0] * t, a[1] + axis[1] * t, a[2] + axis[2] * t];
            let c = &self.blocks[cands[cand].1].0.oklab;
            let d = [c[0] - goal[0], c[1] - goal[1], c[2] - goal[2]];
            d[0] * d[0] + d[1] * d[1] + d[2] * d[2]
        };
        const INF: f32 = f32::MAX / 4.0;
        let mut dp = vec![vec![INF; n + 1]; steps + 1];
        let mut take = vec![vec![false; n + 1]; steps + 1];
        for j in 0..=n {
            dp[0][j] = 0.0;
        }
        for i in 1..=steps {
            for j in 1..=n {
                let skip = dp[i][j - 1];
                let assigned = if dp[i - 1][j - 1] < INF {
                    dp[i - 1][j - 1] + cost(i - 1, j - 1)
                } else {
                    INF
                };
                if assigned < skip {
                    dp[i][j] = assigned;
                    take[i][j] = true;
                } else {
                    dp[i][j] = skip;
                }
            }
        }
        if dp[steps][n] >= INF {
            return None;
        }
        // Backtrack.
        let mut picks = Vec::with_capacity(steps);
        let (mut i, mut j) = (steps, n);
        while i > 0 {
            if take[i][j] {
                picks.push(self.blocks[cands[j - 1].1].1.clone());
                i -= 1;
            }
            j -= 1;
        }
        picks.reverse();
        Some(picks)
    }

    /// Build a palette from explicit block ids (e.g. `minecraft:stone`),
    /// keeping only ids blockpedia knows a color for — unknown or colorless
    /// ids are silently skipped, so check `len()` afterwards.
    pub fn from_block_ids<'a, I>(ids: I) -> Self
    where
        I: IntoIterator<Item = &'a str>,
    {
        let mut blocks = Vec::new();
        for id in ids {
            if let Some(facts) = crate::blockpedia::get_block(id) {
                if let Some(c) = &facts.extras.color {
                    blocks.push((c.to_extended(), facts.id.to_string()));
                }
            }
        }
        Self::from_entries(blocks, false)
    }

    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    pub fn block_ids(&self) -> impl Iterator<Item = &str> {
        self.blocks.iter().map(|(_, id)| id.as_str())
    }

    /// A copy of this palette with ordered dithering enabled: brushes
    /// snapping through it alternate between the two nearest blocks per
    /// voxel (4x4 Bayer), which reads as intermediate shades at a distance
    /// — the classic map-art trick. Ramp/list queries are unaffected.
    pub fn dithered(&self) -> Self {
        Self::from_entries(self.blocks.clone(), true)
    }

    /// Whether brush snapping dithers.
    pub fn is_dithered(&self) -> bool {
        self.dither
    }

    /// Position-aware snap used by brushes: dithered when the palette has
    /// dithering enabled, plain nearest otherwise.
    pub fn snap(&self, target: &ExtendedColorData, x: i32, y: i32, z: i32) -> Option<String> {
        self.snap_index(target, x, y, z)
            .map(|idx| self.blocks[idx].1.clone())
    }

    /// Allocation-free position-aware snap returning the palette entry index.
    #[inline]
    pub fn snap_index(&self, target: &ExtendedColorData, x: i32, y: i32, z: i32) -> Option<usize> {
        self.snap_oklab(target.oklab, x, y, z)
    }

    /// [`Self::snap_index`] for a bare Oklab color.
    #[inline]
    pub(crate) fn snap_oklab(&self, target: [f32; 3], x: i32, y: i32, z: i32) -> Option<usize> {
        if self.dither {
            let pair = self.dither_pair(target)?;
            Some(Self::pick_dither_pair(pair, x, y, z))
        } else {
            self.swatches.nearest(target)
        }
    }

    /// The block [`Self::snap_oklab`] picks, as a placeable state.
    #[inline]
    pub(crate) fn snap_state(&self, target: [f32; 3], x: i32, y: i32, z: i32) -> Option<BlockState> {
        self.snap_oklab(target, x, y, z)
            .map(|index| self.states[index].clone())
    }

    /// Allocation-free pair `(primary_idx, secondary_idx, blend_factor)` for
    /// ordered dithering of a target color, independent of `(x, y, z)`.
    /// Callers can cache this across a constant-color slice (e.g. a WorldY
    /// gradient row) and apply the 4×4 Bayer threshold per voxel.
    #[inline]
    pub fn find_dither_pair(&self, target: &ExtendedColorData) -> Option<(usize, usize, f32)> {
        self.dither_pair(target.oklab)
    }

    /// [`Self::find_dither_pair`] for a bare Oklab color.
    pub(crate) fn dither_pair(&self, t: [f32; 3]) -> Option<(usize, usize, f32)> {
        if self.blocks.is_empty() {
            return None;
        }
        if !self.dither || self.blocks.len() < 2 {
            let idx = self.swatches.nearest(t)?;
            return Some((idx, idx, 0.0));
        }
        let [(ai, _), (bi, _)] = self.swatches.nearest_two(t);
        let a = &self.blocks[ai].0.oklab;
        let b = &self.blocks[bi].0.oklab;
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let len_sq = ab[0] * ab[0] + ab[1] * ab[1] + ab[2] * ab[2];
        if len_sq < 1e-9 {
            return Some((ai, ai, 0.0));
        }
        let at = [t[0] - a[0], t[1] - a[1], t[2] - a[2]];
        let f = ((at[0] * ab[0] + at[1] * ab[1] + at[2] * ab[2]) / len_sq).clamp(0.0, 1.0);
        Some((ai, bi, f))
    }

    /// Apply the 4×4 Bayer ordered-dither threshold to a precomputed dither pair.
    #[inline]
    pub fn pick_dither_pair((ai, bi, f): (usize, usize, f32), x: i32, y: i32, z: i32) -> usize {
        if ai == bi {
            return ai;
        }
        const BAYER: [[f32; 4]; 4] = [
            [0.0, 8.0, 2.0, 10.0],
            [12.0, 4.0, 14.0, 6.0],
            [3.0, 11.0, 1.0, 9.0],
            [15.0, 7.0, 13.0, 5.0],
        ];
        let bx = ((x + y) & 3) as usize;
        let bz = ((z + (y >> 2)) & 3) as usize;
        let threshold = (BAYER[bx][bz] + 0.5) / 16.0;
        if f > threshold { bi } else { ai }
    }

    /// Ordered-dither variant of [`Self::find_closest_index`], allocation-free.
    pub fn find_closest_dithered_index(
        &self,
        target: &ExtendedColorData,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<usize> {
        let pair = self.find_dither_pair(target)?;
        Some(Self::pick_dither_pair(pair, x, y, z))
    }

    /// Ordered-dither variant of [`Self::find_closest`]: finds the two
    /// nearest palette blocks, projects the target onto the Oklab segment
    /// between them, and picks per position via a 4x4 Bayer threshold —
    /// adjacent voxels alternate between the neighboring ramp blocks in
    /// proportion to where the target falls, which reads as extra
    /// intermediate shades at a distance (the classic map-art trick).
    /// Deterministic in (x, y, z).
    pub fn find_closest_dithered(
        &self,
        target: &ExtendedColorData,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<String> {
        self.find_closest_dithered_index(target, x, y, z)
            .map(|idx| self.blocks[idx].1.clone())
    }

    /// Index of the palette entry nearest `target` in Oklab, or None when
    /// the palette is empty. Allocation free, so a caller resolving many
    /// voxels can keep indices and clone the ids once at the end.
    pub fn find_closest_index(&self, target: &ExtendedColorData) -> Option<usize> {
        self.swatches.nearest(target.oklab)
    }

    /// [`Self::find_closest_index`] for a bare Oklab color.
    #[inline]
    pub(crate) fn nearest_oklab(&self, target: [f32; 3]) -> Option<usize> {
        self.swatches.nearest(target)
    }

    /// The two entries nearest `target` in Oklab, nearest first; the second is None in a one-block palette.
    pub(crate) fn find_closest_two(
        &self,
        target: [f32; 3],
    ) -> Option<(Match, Option<Match>)> {
        let [first, second] = self.swatches.nearest_two(target);
        (first.1 < f32::MAX).then_some((first, (second.1 < f32::MAX).then_some(second)))
    }

    /// The block id at a palette index, for resolving a batch of indices.
    pub fn block_id(&self, index: usize) -> Option<&str> {
        self.blocks.get(index).map(|(_, id)| id.as_str())
    }

    pub fn find_closest(&self, target: &ExtendedColorData) -> Option<String> {
        self.find_closest_index(target)
            .map(|index| self.blocks[index].1.clone())
    }
}

// Global default palette
static DEFAULT_PALETTE: OnceLock<Arc<BlockPalette>> = OnceLock::new();

fn get_default_palette() -> Arc<BlockPalette> {
    DEFAULT_PALETTE
        .get_or_init(|| Arc::new(BlockPalette::new_all()))
        .clone()
}

pub trait Brush {
    /// Get the block to place at the given coordinates, optionally using the surface normal
    fn get_block(&self, x: i32, y: i32, z: i32, normal: (f64, f64, f64)) -> Option<BlockState>;

    /// Whether `get_block` actually reads `normal`. The fill loops skip the
    /// shape's `normal_at` call entirely when this is false, which is the
    /// difference between an O(1) and an O(N^3) per voxel cost on a mesh
    /// shape. Defaults to true so an out of tree brush keeps working.
    fn uses_normal(&self) -> bool {
        true
    }
}

/// A brush that places a single specific block
#[derive(Clone)]
pub struct SolidBrush {
    block: BlockState,
}

impl SolidBrush {
    pub fn new(block: BlockState) -> Self {
        Self { block }
    }
}

impl Brush for SolidBrush {
    fn get_block(&self, _x: i32, _y: i32, _z: i32, _normal: (f64, f64, f64)) -> Option<BlockState> {
        Some(self.block.clone())
    }

    fn uses_normal(&self) -> bool {
        false
    }
}

/// A brush that places blocks closest to a specific color
#[derive(Clone)]
pub struct ColorBrush {
    target_color: ExtendedColorData,
    palette: Arc<BlockPalette>,
}

impl ColorBrush {
    pub fn new(r: u8, g: u8, b: u8) -> Self {
        Self {
            target_color: ExtendedColorData::from_rgb(r, g, b),
            palette: get_default_palette(),
        }
    }

    pub fn with_palette(r: u8, g: u8, b: u8, palette: Arc<BlockPalette>) -> Self {
        Self {
            target_color: ExtendedColorData::from_rgb(r, g, b),
            palette,
        }
    }

    pub fn set_palette(&mut self, palette: Arc<BlockPalette>) {
        self.palette = palette;
    }
}

impl Brush for ColorBrush {
    fn get_block(&self, x: i32, y: i32, z: i32, _normal: (f64, f64, f64)) -> Option<BlockState> {
        self.palette.snap_state(self.target_color.oklab, x, y, z)
    }

    fn uses_normal(&self) -> bool {
        false
    }
}

#[derive(Clone, Copy)]
pub enum InterpolationSpace {
    Rgb,
    Oklab,
}

/// A brush that interpolates color linearly between two points
#[derive(Clone)]
pub struct LinearGradientBrush {
    start_pos: (f64, f64, f64),
    end_pos: (f64, f64, f64),
    start_color: ExtendedColorData,
    end_color: ExtendedColorData,
    palette: Arc<BlockPalette>,
    length_sq: f64,
    space: InterpolationSpace,
}

impl LinearGradientBrush {
    pub fn new(
        p1: (i32, i32, i32),
        c1: (u8, u8, u8),
        p2: (i32, i32, i32),
        c2: (u8, u8, u8),
    ) -> Self {
        let start_pos = (p1.0 as f64, p1.1 as f64, p1.2 as f64);
        let end_pos = (p2.0 as f64, p2.1 as f64, p2.2 as f64);
        let dx = end_pos.0 - start_pos.0;
        let dy = end_pos.1 - start_pos.1;
        let dz = end_pos.2 - start_pos.2;

        Self {
            start_pos,
            end_pos,
            start_color: ExtendedColorData::from_rgb(c1.0, c1.1, c1.2),
            end_color: ExtendedColorData::from_rgb(c2.0, c2.1, c2.2),
            palette: get_default_palette(),
            length_sq: dx * dx + dy * dy + dz * dz,
            space: InterpolationSpace::Rgb,
        }
    }

    pub fn with_space(mut self, space: InterpolationSpace) -> Self {
        self.space = space;
        self
    }

    pub fn with_palette(mut self, palette: Arc<BlockPalette>) -> Self {
        self.palette = palette;
        self
    }

    pub fn set_palette(&mut self, palette: Arc<BlockPalette>) {
        self.palette = palette;
    }
}

impl Brush for LinearGradientBrush {
    fn get_block(&self, x: i32, y: i32, z: i32, _normal: (f64, f64, f64)) -> Option<BlockState> {
        let px = x as f64;
        let py = y as f64;
        let pz = z as f64;

        // Project point onto line segment
        let dx = self.end_pos.0 - self.start_pos.0;
        let dy = self.end_pos.1 - self.start_pos.1;
        let dz = self.end_pos.2 - self.start_pos.2;

        let v_x = px - self.start_pos.0;
        let v_y = py - self.start_pos.1;
        let v_z = pz - self.start_pos.2;

        let dot = v_x * dx + v_y * dy + v_z * dz;
        let t = (dot / self.length_sq).clamp(0.0, 1.0);

        let color = match self.space {
            InterpolationSpace::Rgb => {
                let r = (self.start_color.rgb[0] as f64 * (1.0 - t)
                    + self.end_color.rgb[0] as f64 * t) as u8;
                let g = (self.start_color.rgb[1] as f64 * (1.0 - t)
                    + self.end_color.rgb[1] as f64 * t) as u8;
                let b = (self.start_color.rgb[2] as f64 * (1.0 - t)
                    + self.end_color.rgb[2] as f64 * t) as u8;
                ExtendedColorData::oklab_from_rgb(r, g, b)
            }
            InterpolationSpace::Oklab => {
                let l = self.start_color.oklab[0] * (1.0 - t) as f32
                    + self.end_color.oklab[0] * t as f32;
                let a = self.start_color.oklab[1] * (1.0 - t) as f32
                    + self.end_color.oklab[1] * t as f32;
                let b_val = self.start_color.oklab[2] * (1.0 - t) as f32
                    + self.end_color.oklab[2] * t as f32;

                [l, a, b_val]
            }
        };

        self.palette.snap_state(color, x, y, z)
    }

    fn uses_normal(&self) -> bool {
        false
    }
}

#[derive(Clone, Copy)]
pub struct GradientStop {
    pub position: f64, // 0.0 to 1.0
    pub color: ExtendedColorData,
}

#[derive(Clone)]
pub struct MultiPointGradientBrush {
    start_pos: (f64, f64, f64),
    end_pos: (f64, f64, f64),
    stops: Vec<GradientStop>,
    palette: Arc<BlockPalette>,
    length_sq: f64,
    space: InterpolationSpace,
}

impl MultiPointGradientBrush {
    pub fn new(p1: (i32, i32, i32), p2: (i32, i32, i32), stops: Vec<(f64, (u8, u8, u8))>) -> Self {
        let start_pos = (p1.0 as f64, p1.1 as f64, p1.2 as f64);
        let end_pos = (p2.0 as f64, p2.1 as f64, p2.2 as f64);
        let dx = end_pos.0 - start_pos.0;
        let dy = end_pos.1 - start_pos.1;
        let dz = end_pos.2 - start_pos.2;

        let mut gradient_stops: Vec<GradientStop> = stops
            .into_iter()
            .map(|(pos, rgb)| GradientStop {
                position: pos.clamp(0.0, 1.0),
                color: ExtendedColorData::from_rgb(rgb.0, rgb.1, rgb.2),
            })
            .collect();

        // Sort stops by position
        gradient_stops.sort_by(|a, b| a.position.partial_cmp(&b.position).unwrap());

        Self {
            start_pos,
            end_pos,
            stops: gradient_stops,
            palette: get_default_palette(),
            length_sq: dx * dx + dy * dy + dz * dz,
            space: InterpolationSpace::Rgb,
        }
    }

    pub fn with_space(mut self, space: InterpolationSpace) -> Self {
        self.space = space;
        self
    }

    pub fn with_palette(mut self, palette: Arc<BlockPalette>) -> Self {
        self.palette = palette;
        self
    }

    pub fn set_palette(&mut self, palette: Arc<BlockPalette>) {
        self.palette = palette;
    }
}

impl Brush for MultiPointGradientBrush {
    fn get_block(&self, x: i32, y: i32, z: i32, _normal: (f64, f64, f64)) -> Option<BlockState> {
        let px = x as f64;
        let py = y as f64;
        let pz = z as f64;

        let dx = self.end_pos.0 - self.start_pos.0;
        let dy = self.end_pos.1 - self.start_pos.1;
        let dz = self.end_pos.2 - self.start_pos.2;

        let v_x = px - self.start_pos.0;
        let v_y = py - self.start_pos.1;
        let v_z = pz - self.start_pos.2;

        let dot = v_x * dx + v_y * dy + v_z * dz;
        let t = (dot / self.length_sq).clamp(0.0, 1.0);

        // Find stops
        if self.stops.is_empty() {
            return None;
        }

        let mut start_stop = &self.stops[0];
        let mut end_stop = &self.stops[self.stops.len() - 1];

        // If t is before first stop
        if t <= start_stop.position {
            return self.palette.snap_state(start_stop.color.oklab, x, y, z);
        }
        // If t is after last stop
        if t >= end_stop.position {
            return self.palette.snap_state(end_stop.color.oklab, x, y, z);
        }

        // Find the two stops surrounding t
        for i in 0..self.stops.len() - 1 {
            if t >= self.stops[i].position && t <= self.stops[i + 1].position {
                start_stop = &self.stops[i];
                end_stop = &self.stops[i + 1];
                break;
            }
        }

        // Remap t to [0, 1] between stops
        let local_t = (t - start_stop.position) / (end_stop.position - start_stop.position);

        let color = match self.space {
            InterpolationSpace::Rgb => {
                let r = (start_stop.color.rgb[0] as f64 * (1.0 - local_t)
                    + end_stop.color.rgb[0] as f64 * local_t) as u8;
                let g = (start_stop.color.rgb[1] as f64 * (1.0 - local_t)
                    + end_stop.color.rgb[1] as f64 * local_t) as u8;
                let b = (start_stop.color.rgb[2] as f64 * (1.0 - local_t)
                    + end_stop.color.rgb[2] as f64 * local_t) as u8;
                ExtendedColorData::oklab_from_rgb(r, g, b)
            }
            InterpolationSpace::Oklab => {
                let l = start_stop.color.oklab[0] * (1.0 - local_t) as f32
                    + end_stop.color.oklab[0] * local_t as f32;
                let a = start_stop.color.oklab[1] * (1.0 - local_t) as f32
                    + end_stop.color.oklab[1] * local_t as f32;
                let b_val = start_stop.color.oklab[2] * (1.0 - local_t) as f32
                    + end_stop.color.oklab[2] * local_t as f32;
                [l, a, b_val]
            }
        };

        self.palette.snap_state(color, x, y, z)
    }

    fn uses_normal(&self) -> bool {
        false
    }
}

/// A brush that interpolates color bilinearly on a quad defined by 4 corners.
///
/// The quad is defined by 3 points: Origin (P00), Top-Right (P10), Bottom-Left (P01).
/// P11 is implicitly P10 + P01 - P00 (parallelogram) or explicitly P11.
///
/// For simplicity, we define it by Origin and two vectors (u_vec, v_vec) which form the plane basis.
/// We project points onto this plane to find (u, v) coordinates.
///
/// Colors:
/// c00 = Color at Origin (u=0, v=0)
/// c10 = Color at End of U (u=1, v=0)
/// c01 = Color at End of V (u=0, v=1)
/// c11 = Color at Opposite Corner (u=1, v=1)
#[derive(Clone)]
pub struct BilinearGradientBrush {
    origin: (f64, f64, f64),
    u_vec: (f64, f64, f64),
    v_vec: (f64, f64, f64),
    u_len_sq: f64,
    v_len_sq: f64,
    c00: ExtendedColorData,
    c10: ExtendedColorData,
    c01: ExtendedColorData,
    c11: ExtendedColorData,
    palette: Arc<BlockPalette>,
    space: InterpolationSpace,
}

impl BilinearGradientBrush {
    pub fn new(
        origin: (i32, i32, i32),
        u_point: (i32, i32, i32),
        v_point: (i32, i32, i32),
        c00: (u8, u8, u8), // Origin
        c10: (u8, u8, u8), // U-end
        c01: (u8, u8, u8), // V-end
        c11: (u8, u8, u8), // Opposite corner
    ) -> Self {
        let origin_f = (origin.0 as f64, origin.1 as f64, origin.2 as f64);
        let u_vec = (
            u_point.0 as f64 - origin_f.0,
            u_point.1 as f64 - origin_f.1,
            u_point.2 as f64 - origin_f.2,
        );
        let v_vec = (
            v_point.0 as f64 - origin_f.0,
            v_point.1 as f64 - origin_f.1,
            v_point.2 as f64 - origin_f.2,
        );

        let u_len_sq = u_vec.0 * u_vec.0 + u_vec.1 * u_vec.1 + u_vec.2 * u_vec.2;
        let v_len_sq = v_vec.0 * v_vec.0 + v_vec.1 * v_vec.1 + v_vec.2 * v_vec.2;

        Self {
            origin: origin_f,
            u_vec,
            v_vec,
            u_len_sq,
            v_len_sq,
            c00: ExtendedColorData::from_rgb(c00.0, c00.1, c00.2),
            c10: ExtendedColorData::from_rgb(c10.0, c10.1, c10.2),
            c01: ExtendedColorData::from_rgb(c01.0, c01.1, c01.2),
            c11: ExtendedColorData::from_rgb(c11.0, c11.1, c11.2),
            palette: get_default_palette(),
            space: InterpolationSpace::Rgb,
        }
    }

    pub fn with_space(mut self, space: InterpolationSpace) -> Self {
        self.space = space;
        self
    }

    pub fn with_palette(mut self, palette: Arc<BlockPalette>) -> Self {
        self.palette = palette;
        self
    }

    pub fn set_palette(&mut self, palette: Arc<BlockPalette>) {
        self.palette = palette;
    }
}

#[derive(Clone, Copy)]
pub struct GradientPoint {
    pub position: (f64, f64, f64),
    pub color: ExtendedColorData,
}

/// A brush that interpolates color based on arbitrary points in 3D space using Inverse Distance Weighting (IDW).
#[derive(Clone)]
pub struct PointGradientBrush {
    points: Vec<GradientPoint>,
    palette: Arc<BlockPalette>,
    space: InterpolationSpace,
    falloff: f64, // Power parameter for IDW (typically 2.0)
}

impl PointGradientBrush {
    pub fn new(points: Vec<((i32, i32, i32), (u8, u8, u8))>) -> Self {
        let gradient_points = points
            .into_iter()
            .map(|(pos, rgb)| GradientPoint {
                position: (pos.0 as f64, pos.1 as f64, pos.2 as f64),
                color: ExtendedColorData::from_rgb(rgb.0, rgb.1, rgb.2),
            })
            .collect();

        Self {
            points: gradient_points,
            palette: get_default_palette(),
            space: InterpolationSpace::Rgb,
            falloff: 2.0,
        }
    }

    pub fn with_space(mut self, space: InterpolationSpace) -> Self {
        self.space = space;
        self
    }

    pub fn with_palette(mut self, palette: Arc<BlockPalette>) -> Self {
        self.palette = palette;
        self
    }

    pub fn set_palette(&mut self, palette: Arc<BlockPalette>) {
        self.palette = palette;
    }

    pub fn with_decay(mut self, decay: f64) -> Self {
        self.falloff = decay;
        self
    }

    pub fn with_falloff(mut self, falloff: f64) -> Self {
        self.falloff = falloff;
        self
    }
}

impl Brush for PointGradientBrush {
    fn get_block(&self, x: i32, y: i32, z: i32, _normal: (f64, f64, f64)) -> Option<BlockState> {
        if self.points.is_empty() {
            return None;
        }

        let px = x as f64;
        let py = y as f64;
        let pz = z as f64;

        let mut sum_r = 0.0;
        let mut sum_g = 0.0;
        let mut sum_b = 0.0;

        let mut sum_l = 0.0;
        let mut sum_a = 0.0;
        let mut sum_ok_b = 0.0;

        let mut total_weight = 0.0;

        for point in &self.points {
            let dx = px - point.position.0;
            let dy = py - point.position.1;
            let dz = pz - point.position.2;
            let dist_sq = dx * dx + dy * dy + dz * dz;
            let dist = dist_sq.sqrt();

            if dist < 1e-6 {
                return self.palette.snap_state(point.color.oklab, x, y, z);
            }

            let weight = 1.0 / dist.powf(self.falloff);
            total_weight += weight;

            match self.space {
                InterpolationSpace::Rgb => {
                    sum_r += point.color.rgb[0] as f64 * weight;
                    sum_g += point.color.rgb[1] as f64 * weight;
                    sum_b += point.color.rgb[2] as f64 * weight;
                }
                InterpolationSpace::Oklab => {
                    sum_l += point.color.oklab[0] as f64 * weight;
                    sum_a += point.color.oklab[1] as f64 * weight;
                    sum_ok_b += point.color.oklab[2] as f64 * weight;
                }
            }
        }

        let color = if total_weight > 0.0 {
            match self.space {
                InterpolationSpace::Rgb => {
                    let r = (sum_r / total_weight) as u8;
                    let g = (sum_g / total_weight) as u8;
                    let b = (sum_b / total_weight) as u8;
                    ExtendedColorData::oklab_from_rgb(r, g, b)
                }
                InterpolationSpace::Oklab => {
                    let l = (sum_l / total_weight) as f32;
                    let a = (sum_a / total_weight) as f32;
                    let b = (sum_ok_b / total_weight) as f32;
                    [l, a, b]
                }
            }
        } else {
            // Should be unreachable if points is not empty, but fallback to first point
            self.points[0].color.oklab
        };

        self.palette.snap_state(color, x, y, z)
    }

    fn uses_normal(&self) -> bool {
        false
    }
}

impl Brush for BilinearGradientBrush {
    fn get_block(&self, x: i32, y: i32, z: i32, _normal: (f64, f64, f64)) -> Option<BlockState> {
        // Project point onto the two axes
        let px = x as f64 - self.origin.0;
        let py = y as f64 - self.origin.1;
        let pz = z as f64 - self.origin.2;

        // u = P . U / |U|^2
        let u = if self.u_len_sq > 0.0 {
            (px * self.u_vec.0 + py * self.u_vec.1 + pz * self.u_vec.2) / self.u_len_sq
        } else {
            0.0
        }
        .clamp(0.0, 1.0);

        // v = P . V / |V|^2
        let v = if self.v_len_sq > 0.0 {
            (px * self.v_vec.0 + py * self.v_vec.1 + pz * self.v_vec.2) / self.v_len_sq
        } else {
            0.0
        }
        .clamp(0.0, 1.0);

        // Bilinear interpolation
        // C(u, v) = lerp(lerp(c00, c10, u), lerp(c01, c11, u), v)

        let color = match self.space {
            InterpolationSpace::Rgb => {
                // Top edge
                let r_top = self.c00.rgb[0] as f64 * (1.0 - u) + self.c10.rgb[0] as f64 * u;
                let g_top = self.c00.rgb[1] as f64 * (1.0 - u) + self.c10.rgb[1] as f64 * u;
                let b_top = self.c00.rgb[2] as f64 * (1.0 - u) + self.c10.rgb[2] as f64 * u;

                // Bottom edge
                let r_bot = self.c01.rgb[0] as f64 * (1.0 - u) + self.c11.rgb[0] as f64 * u;
                let g_bot = self.c01.rgb[1] as f64 * (1.0 - u) + self.c11.rgb[1] as f64 * u;
                let b_bot = self.c01.rgb[2] as f64 * (1.0 - u) + self.c11.rgb[2] as f64 * u;

                // Final
                let r = (r_top * (1.0 - v) + r_bot * v) as u8;
                let g = (g_top * (1.0 - v) + g_bot * v) as u8;
                let b = (b_top * (1.0 - v) + b_bot * v) as u8;

                ExtendedColorData::oklab_from_rgb(r, g, b)
            }
            InterpolationSpace::Oklab => {
                // Similar logic but in Oklab space
                let l_top = self.c00.oklab[0] * (1.0 - u) as f32 + self.c10.oklab[0] * u as f32;
                let a_top = self.c00.oklab[1] * (1.0 - u) as f32 + self.c10.oklab[1] * u as f32;
                let b_top = self.c00.oklab[2] * (1.0 - u) as f32 + self.c10.oklab[2] * u as f32;

                let l_bot = self.c01.oklab[0] * (1.0 - u) as f32 + self.c11.oklab[0] * u as f32;
                let a_bot = self.c01.oklab[1] * (1.0 - u) as f32 + self.c11.oklab[1] * u as f32;
                let b_bot = self.c01.oklab[2] * (1.0 - u) as f32 + self.c11.oklab[2] * u as f32;

                let l = l_top * (1.0 - v) as f32 + l_bot * v as f32;
                let a = a_top * (1.0 - v) as f32 + a_bot * v as f32;
                let b = b_top * (1.0 - v) as f32 + b_bot * v as f32;
                [l, a, b]
            }
        };

        self.palette.snap_state(color, x, y, z)
    }

    fn uses_normal(&self) -> bool {
        false
    }
}

/// A brush that shades blocks based on surface normal relative to a light source
#[derive(Clone)]
pub struct ShadedBrush {
    base_color: ExtendedColorData,
    light_dir: (f64, f64, f64),
    palette: Arc<BlockPalette>,
}

impl ShadedBrush {
    pub fn new(base_rgb: (u8, u8, u8), light_dir: (f64, f64, f64)) -> Self {
        // Normalize light dir
        let len =
            (light_dir.0 * light_dir.0 + light_dir.1 * light_dir.1 + light_dir.2 * light_dir.2)
                .sqrt();
        let normalized_dir = if len == 0.0 {
            (0.0, 1.0, 0.0)
        } else {
            (light_dir.0 / len, light_dir.1 / len, light_dir.2 / len)
        };

        Self {
            base_color: ExtendedColorData::from_rgb(base_rgb.0, base_rgb.1, base_rgb.2),
            light_dir: normalized_dir,
            palette: get_default_palette(),
        }
    }

    pub fn with_palette(mut self, palette: Arc<BlockPalette>) -> Self {
        self.palette = palette;
        self
    }

    pub fn set_palette(&mut self, palette: Arc<BlockPalette>) {
        self.palette = palette;
    }
}

impl Brush for ShadedBrush {
    fn get_block(&self, x: i32, y: i32, z: i32, normal: (f64, f64, f64)) -> Option<BlockState> {
        // Simple Lambertian shading: dot(N, L)
        // Range [-1, 1], map to brightness [0.2, 1.0] for example
        let dot =
            normal.0 * self.light_dir.0 + normal.1 * self.light_dir.1 + normal.2 * self.light_dir.2;

        // Map [-1, 1] to [0.3, 1.0] (ambient light)
        let intensity = ((dot + 1.0) / 2.0 * 0.7 + 0.3).clamp(0.0, 1.0);

        let r = (self.base_color.rgb[0] as f64 * intensity) as u8;
        let g = (self.base_color.rgb[1] as f64 * intensity) as u8;
        let b = (self.base_color.rgb[2] as f64 * intensity) as u8;

        let color = ExtendedColorData::oklab_from_rgb(r, g, b);

        self.palette.snap_state(color, x, y, z)
    }
}

/// A brush that lights surfaces from a cone spotlight: Lambert shading toward
/// the light position, attenuated by a smoothstep cone falloff around the
/// spotlight direction, with a small ambient floor so back faces stay visible.
#[derive(Clone)]
pub struct SpotlightBrush {
    light_pos: (f64, f64, f64),
    /// Normalized aim direction of the cone.
    direction: (f64, f64, f64),
    cone_angle_rad: f64,
    base_color: ExtendedColorData,
    palette: Arc<BlockPalette>,
}

impl SpotlightBrush {
    pub fn new(
        light_pos: (f64, f64, f64),
        direction: (f64, f64, f64),
        cone_angle_deg: f64,
        color: (u8, u8, u8),
    ) -> Self {
        let len =
            (direction.0 * direction.0 + direction.1 * direction.1 + direction.2 * direction.2)
                .sqrt();
        let direction = if len < 1e-12 {
            (0.0, -1.0, 0.0)
        } else {
            (direction.0 / len, direction.1 / len, direction.2 / len)
        };
        Self {
            light_pos,
            direction,
            cone_angle_rad: cone_angle_deg.max(1e-6).to_radians(),
            base_color: ExtendedColorData::from_rgb(color.0, color.1, color.2),
            palette: get_default_palette(),
        }
    }

    pub fn with_palette(mut self, palette: Arc<BlockPalette>) -> Self {
        self.palette = palette;
        self
    }

    pub fn set_palette(&mut self, palette: Arc<BlockPalette>) {
        self.palette = palette;
    }
}

impl Brush for SpotlightBrush {
    fn get_block(&self, x: i32, y: i32, z: i32, normal: (f64, f64, f64)) -> Option<BlockState> {
        // L: unit vector from the voxel toward the light.
        let lx = self.light_pos.0 - x as f64;
        let ly = self.light_pos.1 - y as f64;
        let lz = self.light_pos.2 - z as f64;
        let len = (lx * lx + ly * ly + lz * lz).sqrt();
        let (lx, ly, lz) = if len < 1e-12 {
            (0.0, 1.0, 0.0)
        } else {
            (lx / len, ly / len, lz / len)
        };

        let lambert = (normal.0 * lx + normal.1 * ly + normal.2 * lz).max(0.0);

        // Cone falloff: angle between (-L) (light -> voxel) and the aim
        // direction; full intensity inside 0.7 * cone_angle, smoothstep to 0
        // at the cone edge.
        let cos_angle =
            (-lx) * self.direction.0 + (-ly) * self.direction.1 + (-lz) * self.direction.2;
        let angle = cos_angle.clamp(-1.0, 1.0).acos();
        let inner = 0.7 * self.cone_angle_rad;
        let outer = self.cone_angle_rad;
        let cone = if angle <= inner {
            1.0
        } else if angle >= outer {
            0.0
        } else {
            let t = ((outer - angle) / (outer - inner)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };

        // 0.04 ambient floor keeps unlit faces from going pure black.
        let intensity = (lambert * cone).max(0.04);

        let r = (self.base_color.rgb[0] as f64 * intensity) as u8;
        let g = (self.base_color.rgb[1] as f64 * intensity) as u8;
        let b = (self.base_color.rgb[2] as f64 * intensity) as u8;
        let color = ExtendedColorData::oklab_from_rgb(r, g, b);
        self.palette.snap_state(color, x, y, z)
    }
}

/// A brush that interpolates a multi-stop color gradient along a parametric curve.
/// Uses the `t` parameter from ParametricShape when available, falls back to
/// spatial projection along a direction vector.
#[derive(Clone)]
pub struct CurveGradientBrush {
    stops: Vec<GradientStop>,
    palette: Arc<BlockPalette>,
    space: InterpolationSpace,
    // Fallback spatial projection axis
    fallback_start: (f64, f64, f64),
    fallback_end: (f64, f64, f64),
    fallback_length_sq: f64,
}

impl CurveGradientBrush {
    pub fn new(stops: Vec<(f64, (u8, u8, u8))>) -> Self {
        let mut gradient_stops: Vec<GradientStop> = stops
            .into_iter()
            .map(|(pos, rgb)| GradientStop {
                position: pos.clamp(0.0, 1.0),
                color: ExtendedColorData::from_rgb(rgb.0, rgb.1, rgb.2),
            })
            .collect();
        gradient_stops.sort_by(|a, b| a.position.partial_cmp(&b.position).unwrap());

        Self {
            stops: gradient_stops,
            palette: get_default_palette(),
            space: InterpolationSpace::Rgb,
            fallback_start: (0.0, 0.0, 0.0),
            fallback_end: (0.0, 1.0, 0.0),
            fallback_length_sq: 1.0,
        }
    }

    pub fn with_space(mut self, space: InterpolationSpace) -> Self {
        self.space = space;
        self
    }

    pub fn with_palette(mut self, palette: Arc<BlockPalette>) -> Self {
        self.palette = palette;
        self
    }

    pub fn set_palette(&mut self, palette: Arc<BlockPalette>) {
        self.palette = palette;
    }

    pub fn with_fallback_axis(mut self, start: (f64, f64, f64), end: (f64, f64, f64)) -> Self {
        let dx = end.0 - start.0;
        let dy = end.1 - start.1;
        let dz = end.2 - start.2;
        self.fallback_start = start;
        self.fallback_end = end;
        self.fallback_length_sq = dx * dx + dy * dy + dz * dz;
        self
    }

    /// The Oklab color at `t`.
    fn interpolate_color(&self, t: f64) -> Option<[f32; 3]> {
        if self.stops.is_empty() {
            return None;
        }
        if t <= self.stops[0].position {
            return Some(self.stops[0].color.oklab);
        }
        let last = self.stops.len() - 1;
        if t >= self.stops[last].position {
            return Some(self.stops[last].color.oklab);
        }

        let mut start_stop = &self.stops[0];
        let mut end_stop = &self.stops[last];
        for i in 0..self.stops.len() - 1 {
            if t >= self.stops[i].position && t <= self.stops[i + 1].position {
                start_stop = &self.stops[i];
                end_stop = &self.stops[i + 1];
                break;
            }
        }

        let local_t = if (end_stop.position - start_stop.position).abs() < 1e-10 {
            0.0
        } else {
            (t - start_stop.position) / (end_stop.position - start_stop.position)
        };

        Some(match self.space {
            InterpolationSpace::Rgb => {
                let r = (start_stop.color.rgb[0] as f64 * (1.0 - local_t)
                    + end_stop.color.rgb[0] as f64 * local_t) as u8;
                let g = (start_stop.color.rgb[1] as f64 * (1.0 - local_t)
                    + end_stop.color.rgb[1] as f64 * local_t) as u8;
                let b = (start_stop.color.rgb[2] as f64 * (1.0 - local_t)
                    + end_stop.color.rgb[2] as f64 * local_t) as u8;
                ExtendedColorData::oklab_from_rgb(r, g, b)
            }
            InterpolationSpace::Oklab => {
                let l = start_stop.color.oklab[0] * (1.0 - local_t) as f32
                    + end_stop.color.oklab[0] * local_t as f32;
                let a = start_stop.color.oklab[1] * (1.0 - local_t) as f32
                    + end_stop.color.oklab[1] * local_t as f32;
                let b_val = start_stop.color.oklab[2] * (1.0 - local_t) as f32
                    + end_stop.color.oklab[2] * local_t as f32;
                [l, a, b_val]
            }
        })
    }

    fn spatial_t(&self, x: i32, y: i32, z: i32) -> f64 {
        if self.fallback_length_sq == 0.0 {
            return 0.0;
        }
        let dx = self.fallback_end.0 - self.fallback_start.0;
        let dy = self.fallback_end.1 - self.fallback_start.1;
        let dz = self.fallback_end.2 - self.fallback_start.2;
        let vx = x as f64 - self.fallback_start.0;
        let vy = y as f64 - self.fallback_start.1;
        let vz = z as f64 - self.fallback_start.2;
        let dot = vx * dx + vy * dy + vz * dz;
        (dot / self.fallback_length_sq).clamp(0.0, 1.0)
    }

    /// Get block using parametric t when available, falling back to spatial projection.
    pub fn get_block_parametric(
        &self,
        x: i32,
        y: i32,
        z: i32,
        _normal: (f64, f64, f64),
        t: Option<f64>,
    ) -> Option<BlockState> {
        let param = t.unwrap_or_else(|| self.spatial_t(x, y, z));
        self.interpolate_color(param)
            .and_then(|color| self.palette.snap_state(color, x, y, z))
    }
}

impl Brush for CurveGradientBrush {
    fn get_block(&self, x: i32, y: i32, z: i32, normal: (f64, f64, f64)) -> Option<BlockState> {
        self.get_block_parametric(x, y, z, normal, None)
    }
}

/// Sample a multi-stop color gradient at `t` in [0, 1], interpolating in `space`.
/// Returns the Oklab color.
pub(crate) fn sample_stops(stops: &[GradientStop], t: f64, space: InterpolationSpace) -> [f32; 3] {
    if stops.is_empty() {
        return ExtendedColorData::oklab_from_rgb(0, 0, 0);
    }
    let t = t.clamp(0.0, 1.0);
    if t <= stops[0].position {
        return stops[0].color.oklab;
    }
    let last = &stops[stops.len() - 1];
    if t >= last.position {
        return last.color.oklab;
    }
    let (mut a, mut b) = (&stops[0], last);
    for i in 0..stops.len() - 1 {
        if t >= stops[i].position && t <= stops[i + 1].position {
            a = &stops[i];
            b = &stops[i + 1];
            break;
        }
    }
    let lt = if b.position > a.position {
        ((t - a.position) / (b.position - a.position)) as f32
    } else {
        0.0
    };
    match space {
        InterpolationSpace::Rgb => {
            let mix =
                |i: usize| (a.color.rgb[i] as f32 * (1.0 - lt) + b.color.rgb[i] as f32 * lt) as u8;
            ExtendedColorData::oklab_from_rgb(mix(0), mix(1), mix(2))
        }
        InterpolationSpace::Oklab => {
            let (a, b) = (a.color.oklab, b.color.oklab);
            std::array::from_fn(|i| a[i] * (1.0 - lt) + b[i] * lt)
        }
    }
}

/// A brush that colors each voxel from any scalar [`crate::sdf::Field`]:
/// evaluates the compiled field at the voxel center `(x + 0.5, y + 0.5, z + 0.5)`,
/// remaps `[lo, hi]` to `[0, 1]`, and reads a multi-stop gradient.
#[derive(Clone)]
pub struct FieldBrush {
    field: Arc<crate::sdf::CompiledField>,
    stops: Vec<GradientStop>,
    lo: f64,
    hi: f64,
    palette: Arc<BlockPalette>,
    space: InterpolationSpace,
}

impl FieldBrush {
    /// Construct from any [`crate::sdf::Field`] (distance field, noise, expression,
    /// cellular pattern, etc.).
    pub fn new(
        field: crate::sdf::Field,
        stops: Vec<GradientStop>,
        lo: f64,
        hi: f64,
    ) -> Result<Self, String> {
        if stops.is_empty()
            || !lo.is_finite()
            || !hi.is_finite()
            || lo >= hi
            || stops
                .iter()
                .any(|stop| !stop.position.is_finite() || !(0.0..=1.0).contains(&stop.position))
            || stops
                .windows(2)
                .any(|pair| pair[0].position > pair[1].position)
        {
            return Err("field brush requires lo < hi and nondecreasing stops in [0, 1]".into());
        }
        field.validate()?;
        let compiled = field.compile();
        Ok(Self {
            field: Arc::new(compiled),
            stops,
            lo,
            hi,
            palette: get_default_palette(),
            space: InterpolationSpace::Oklab,
        })
    }

    pub fn with_space(mut self, space: InterpolationSpace) -> Self {
        self.space = space;
        self
    }

    pub fn with_palette(mut self, palette: Arc<BlockPalette>) -> Self {
        self.palette = palette;
        self
    }

    pub fn set_palette(&mut self, palette: Arc<BlockPalette>) {
        self.palette = palette;
    }
}

impl Brush for FieldBrush {
    fn get_block(&self, x: i32, y: i32, z: i32, _normal: (f64, f64, f64)) -> Option<BlockState> {
        if self.stops.is_empty() {
            return None;
        }
        let v = self
            .field
            .eval(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5) as f64;
        let t = if self.hi > self.lo {
            (v - self.lo) / (self.hi - self.lo)
        } else {
            0.0
        };
        self.palette.snap_state(sample_stops(&self.stops, t, self.space), x, y, z)
    }

    fn uses_normal(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod swatch_tests {
    use super::*;

    /// The obvious scans the grouped search must agree with, ties included.
    fn nearest_two_plain(palette: &BlockPalette, target: &ExtendedColorData) -> [(usize, f32); 2] {
        let [mut a, mut b] = [(0, f32::MAX); 2];
        for (i, (color, _)) in palette.entries().iter().enumerate() {
            let d = target.distance_oklab(color);
            if d < a.1 {
                b = a;
                a = (i, d);
            } else if d < b.1 {
                b = (i, d);
            }
        }
        [a, b]
    }

    #[test]
    fn grouped_search_matches_a_plain_scan() {
        let all = BlockPalette::new_all();
        // Repeated colors make ties; sizes cover partly filled groups.
        let tied: Vec<_> = (0..3).flat_map(|_| all.entries()[..5].to_vec()).collect();
        for palette in [
            BlockPalette::from_entries(tied, true),
            BlockPalette::from_block_ids(["minecraft:stone", "minecraft:dirt"]),
            BlockPalette::new_concrete(),
            all,
        ] {
            for i in 0..4096u32 {
                let rgb = i.wrapping_mul(2_654_435_761);
                let target =
                    ExtendedColorData::from_rgb((rgb >> 24) as u8, (rgb >> 16) as u8, (rgb >> 8) as u8);
                let plain = nearest_two_plain(&palette, &target);
                assert_eq!(palette.swatches.nearest_two(target.oklab), plain);
                assert_eq!(palette.find_closest_index(&target), Some(plain[0].0));
            }
        }
    }

    #[test]
    fn empty_palettes_and_nan_targets_match_nothing() {
        let empty = BlockPalette::from_block_ids([]).dithered();
        assert_eq!(empty.snap_oklab([0.5; 3], 0, 0, 0), None);
        assert_eq!(BlockPalette::new_wool().nearest_oklab([f32::NAN; 3]), None);
    }
}
