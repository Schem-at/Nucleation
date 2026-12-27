//! Slime IR: a contraption as a few lines of oriented ASCII, and back.
//!
//! ```text
//! slime/1 top @0,0,0 4x1x2
//! y=0
//! <O S  <S .
//! .  >S S  >O
//! ```
//!
//! # Notation
//!
//! One token per cell, separated by spaces.
//!
//! | Token | Block |
//! |---|---|
//! | `.` | air |
//! | `>P` `>S` `>O` | piston, sticky piston, observer |
//! | `>h` `>hs` | head of a piston, head of a sticky piston |
//! | `S` `H` | slime block, honey block |
//! | `G` | white glazed terracotta facing north |
//! | `#` | obsidian |
//! | `R` `L` `N` `T` `C` | redstone block, lamp, note block, TNT, cobblestone |
//!
//! The arrow is always the block's `facing`: where a piston pushes, and what an
//! observer *watches* (its signal comes out of the other end). `>` `<` `^` `v`
//! lie in the page. A block facing out of it takes the first letter of its
//! direction instead: `uP` faces up, `dO` watches down. The six letters `n s e w
//! u d` are accepted in any view.
//!
//! A trailing `*` means on: an extended piston (`>S*`), a powered observer, a
//! lit lamp.
//!
//! Every other block gets a numbered token and a legend line, and the letter
//! still says how a piston treats it: `G1` rides a push but not a pull, `#1`
//! cannot be moved, `~1` breaks, `X1` is ordinary.
//!
//! ```text
//! G1 = lime_glazed_terracotta[facing=east]
//! ```
//!
//! # Views
//!
//! | View | Layer | Right | Down the page |
//! |---|---|---|---|
//! | [`View::Top`] | one `y` | east | south |
//! | [`View::Front`] | one `z` | east | down |
//! | [`View::Side`] | one `x` | south | down |
//!
//! `@x,y,z` is the lowest corner, and layer labels are world coordinates, so a
//! position from a report can be found on the page. `y=0..3` stands for four
//! identical layers. Text after `//` is ignored.
//!
//! # Size
//!
//! The text of a flying machine is about a tenth of its schematic SNBT. General
//! redstone comes to about a quarter, since dust and repeaters have no tokens of
//! their own and fill the legend. The JSON form adds a summary and is larger:
//! use the text for a model to read and the JSON for a program.
//!
//! # Reading
//!
//! The parser asks for as little as it can: with no header the view is top at
//! the origin, and with no layer line the rows are one layer.

use std::collections::BTreeMap;

use mc_tick::Dir;
use serde::{Deserialize, Serialize};

use super::blocks::{canonical_descriptor, facing, name, pos, prop, BlockMap, Cell, Grid};
use super::SlimestoneError;

const FORMAT: &str = "slime/1";

/// Which way the page cuts through the build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    /// Horizontal layers, seen from above. Best for machines flying level.
    #[default]
    Top,
    /// Vertical layers across `z`, seen looking north.
    Front,
    /// Vertical layers across `x`, seen looking east.
    Side,
}

impl View {
    const ALL: [View; 3] = [View::Top, View::Front, View::Side];

    fn word(self) -> &'static str {
        match self {
            View::Top => "top",
            View::Front => "front",
            View::Side => "side",
        }
    }

    /// `(layer, column, row)` axis indices.
    fn axes(self) -> (usize, usize, usize) {
        match self {
            View::Top => (1, 0, 2),
            View::Front => (2, 0, 1),
            View::Side => (0, 2, 1),
        }
    }

    /// Whether the first row on the page is the highest coordinate.
    fn rows_descend(self) -> bool {
        self != View::Top
    }

    fn arrow(self, dir: Dir) -> char {
        let (right, up) = match self {
            View::Top => (Dir::East, Dir::North),
            View::Front => (Dir::East, Dir::Up),
            View::Side => (Dir::South, Dir::Up),
        };
        match dir {
            d if d == right => '>',
            d if d == right.opposite() => '<',
            d if d == up => '^',
            d if d == up.opposite() => 'v',
            d => d.name().chars().next().unwrap_or('?'),
        }
    }

    fn direction(self, arrow: char) -> Option<Dir> {
        mc_tick::ALL_DIRS
            .into_iter()
            .find(|d| self.arrow(*d) == arrow || d.name().starts_with(arrow))
    }
}

/// One layer, or a run of identical ones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlimeLayer {
    /// World coordinate of the first layer along the view's depth axis.
    pub from: i32,
    /// World coordinate of the last; equal to `from` for a single layer.
    pub to: i32,
    /// Rows of space-separated tokens. Trailing air is dropped.
    pub rows: Vec<String>,
}

/// One piston or observer, by position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// Where it stands.
    pub pos: Cell,
    /// `piston`, `sticky_piston`, or `observer`.
    pub kind: String,
    /// Where a piston pushes, or what an observer watches.
    pub facing: String,
}

/// The counts and devices a reader wants before looking at the layers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlimeSummary {
    /// Total blocks.
    pub blocks: usize,
    /// Blocks by name, without the `minecraft:` prefix.
    pub counts: BTreeMap<String, usize>,
    /// Every piston and observer.
    pub devices: Vec<Device>,
}

/// A contraption in compact form. Serialises to JSON, prints as text.
///
/// Both forms carry every block and both read back to the same [`BlockMap`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlimeIr {
    /// Notation version, `slime/1`.
    pub format: String,
    /// How the layers are cut.
    pub view: View,
    /// Lowest corner of the build.
    pub origin: Cell,
    /// Extent along `x`, `y`, `z`.
    pub size: Cell,
    /// Numbered tokens and the blocks they stand for.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub legend: BTreeMap<String, String>,
    /// The build. Layers with nothing in them are left out.
    pub layers: Vec<SlimeLayer>,
    /// What is in it.
    #[serde(default)]
    pub summary: SlimeSummary,
}

const PLAIN: [(&str, &str); 11] = [
    ("S", "minecraft:slime_block"),
    ("H", "minecraft:honey_block"),
    ("G", "minecraft:white_glazed_terracotta[facing=north]"),
    ("#", "minecraft:obsidian"),
    ("R", "minecraft:redstone_block"),
    ("L", "minecraft:redstone_lamp[lit=false]"),
    ("L*", "minecraft:redstone_lamp[lit=true]"),
    ("N", "minecraft:note_block[instrument=harp,note=0,powered=false]"),
    ("T", "minecraft:tnt[unstable=false]"),
    ("C", "minecraft:cobblestone"),
    (".", "minecraft:air"),
];

/// Device letter to block name and the property a `*` turns on.
const DEVICES: [(&str, &str, &str); 3] = [
    ("P", "minecraft:piston", "extended"),
    ("S", "minecraft:sticky_piston", "extended"),
    ("O", "minecraft:observer", "powered"),
];

const HEADS: [(&str, &str); 2] = [("h", "normal"), ("hs", "sticky")];

/// The built-in token for a block, if the notation has one.
fn encode(view: View, descriptor: &str) -> Option<String> {
    if let Some((token, _)) = PLAIN.iter().find(|(_, d)| *d == descriptor) {
        return Some((*token).to_string());
    }
    let arrow = view.arrow(facing(descriptor)?);
    let mut candidates = Vec::with_capacity(2);
    if let Some((letter, _, flag)) = DEVICES.iter().find(|(_, n, _)| *n == name(descriptor)) {
        let on = if prop(descriptor, flag) == Some("true") { "*" } else { "" };
        candidates.push(format!("{arrow}{letter}{on}"));
    } else if name(descriptor) == "minecraft:piston_head" {
        candidates.extend(HEADS.iter().map(|(suffix, _)| format!("{arrow}{suffix}")));
    }
    // A state with an unusual property reads back differently: legend it instead.
    candidates
        .into_iter()
        .find(|token| decode_builtin(view, token).as_deref() == Some(descriptor))
}

fn decode_builtin(view: View, token: &str) -> Option<String> {
    if let Some((_, d)) = PLAIN.iter().find(|(t, _)| *t == token) {
        return Some((*d).to_string());
    }
    let mut chars = token.chars();
    let dir = view.direction(chars.next()?)?.name();
    let body = chars.as_str();
    if let Some((_, kind)) = HEADS.iter().find(|(suffix, _)| *suffix == body) {
        return Some(format!("minecraft:piston_head[facing={dir},short=false,type={kind}]"));
    }
    let (letter, on) = match body.strip_suffix('*') {
        Some(letter) => (letter, true),
        None => (body, false),
    };
    let (_, name, flag) = DEVICES.iter().find(|(l, _, _)| *l == letter)?;
    Some(canonical_descriptor(&format!("{name}[facing={dir},{flag}={on}]")))
}

/// The letter that says how a piston treats a block with no token of its own.
fn class_letter(grid: Option<&Grid>, at: Cell, descriptor: &str) -> char {
    if name(descriptor).ends_with("_glazed_terracotta") {
        return 'G';
    }
    let Some(traits) = grid.map(|g| g.traits_at(pos(at))) else {
        return 'X';
    };
    if traits.breaks {
        '~'
    } else if !traits.movable {
        '#'
    } else if traits.push_only {
        'G'
    } else {
        'X'
    }
}

fn is_legend_token(token: &str) -> bool {
    let mut chars = token.chars();
    matches!(chars.next(), Some('G' | '#' | '~' | 'X'))
        && !chars.as_str().is_empty()
        && chars.all(|c| c.is_ascii_digit())
}

fn short(descriptor: &str) -> &str {
    descriptor.strip_prefix("minecraft:").unwrap_or(descriptor)
}

impl SlimeIr {
    /// Encode a build as seen from above.
    pub fn from_blocks(blocks: &BlockMap) -> Self {
        Self::from_blocks_in(blocks, View::Top)
    }

    /// Encode a build in whichever view prints shortest.
    pub fn from_blocks_shortest(blocks: &BlockMap) -> Self {
        View::ALL
            .into_iter()
            .map(|view| Self::from_blocks_in(blocks, view))
            .min_by_key(|ir| ir.to_text().len())
            .expect("there are three views")
    }

    /// Encode a build in the view given.
    pub fn from_blocks_in(blocks: &BlockMap, view: View) -> Self {
        let (origin, hi) = blocks.bounds().unwrap_or(([0; 3], [-1; 3]));
        let size: Cell = std::array::from_fn(|i| hi[i] - origin[i] + 1);
        let (depth, col, row) = view.axes();
        let (width, height) = (size[col] as usize, size[row] as usize);

        let mut grid = None;
        let mut legend = BTreeMap::new();
        let mut tokens: BTreeMap<&str, String> = BTreeMap::new();
        let mut next = BTreeMap::new();
        let mut pages: BTreeMap<i32, Vec<Vec<String>>> = BTreeMap::new();
        for (at, d) in blocks.iter() {
            let token = tokens.entry(d).or_insert_with(|| {
                encode(view, d).unwrap_or_else(|| {
                    let grid = grid.get_or_insert_with(|| Grid::new(blocks).ok());
                    let class = class_letter(grid.as_ref(), at, d);
                    let number = next.entry(class).or_insert(0);
                    *number += 1;
                    let token = format!("{class}{number}");
                    legend.insert(token.clone(), short(d).to_string());
                    token
                })
            });
            let down = if view.rows_descend() { hi[row] - at[row] } else { at[row] - origin[row] };
            let page = pages
                .entry(at[depth])
                .or_insert_with(|| vec![vec![".".to_string(); width]; height]);
            page[down as usize][(at[col] - origin[col]) as usize] = token.clone();
        }

        let mut layers: Vec<SlimeLayer> = Vec::new();
        for (at, page) in pages {
            let rows: Vec<String> = page
                .into_iter()
                .map(|cells| {
                    let used = cells.iter().rposition(|t| t != ".").map_or(1, |last| last + 1);
                    cells[..used].join(" ")
                })
                .collect();
            match layers.last_mut() {
                Some(last) if last.to + 1 == at && last.rows == rows => last.to = at,
                _ => layers.push(SlimeLayer { from: at, to: at, rows }),
            }
        }
        Self {
            format: FORMAT.to_string(),
            view,
            origin,
            size,
            legend,
            layers,
            summary: summarise(blocks),
        }
    }

    /// Decode back to blocks.
    pub fn to_blocks(&self) -> Result<BlockMap, SlimestoneError> {
        let mut blocks = BlockMap::new();
        for layer in &self.layers {
            let rows = layer.rows.iter().map(|row| (0, row.as_str())).collect::<Vec<_>>();
            place(&mut blocks, self.view, self.origin, &self.legend, (layer.from, layer.to), &rows)?;
        }
        Ok(blocks)
    }

    /// Print the text form, columns lined up.
    pub fn to_text(&self) -> String {
        use std::fmt::Write as _;
        let [x, y, z] = self.origin;
        let [sx, sy, sz] = self.size;
        let mut out = format!("{FORMAT} {} @{x},{y},{z} {sx}x{sy}x{sz}\n", self.view.word());
        for (token, block) in &self.legend {
            let _ = writeln!(out, "{token} = {block}");
        }
        let axis = ["x", "y", "z"][self.view.axes().0];
        for layer in &self.layers {
            // Lined up within a layer only: one long token would otherwise pad
            // its column on every page.
            let mut widths: Vec<usize> = Vec::new();
            for row in &layer.rows {
                for (i, token) in row.split(' ').enumerate() {
                    if i == widths.len() {
                        widths.push(0);
                    }
                    widths[i] = widths[i].max(token.len());
                }
            }
            if layer.from == layer.to {
                let _ = writeln!(out, "{axis}={}", layer.from);
            } else {
                let _ = writeln!(out, "{axis}={}..{}", layer.from, layer.to);
            }
            for row in &layer.rows {
                let cells: Vec<String> = row
                    .split(' ')
                    .zip(&widths)
                    .map(|(token, width)| format!("{token:<width$}"))
                    .collect();
                out.push_str(cells.join(" ").trim_end());
                out.push('\n');
            }
        }
        out
    }

    /// Read the text form.
    ///
    /// The result is re-encoded from the blocks it describes, so hand-written
    /// text comes back normalised.
    pub fn parse(text: &str) -> Result<Self, SlimestoneError> {
        let mut view = View::Top;
        let mut origin = [0; 3];
        let mut legend = BTreeMap::new();
        let mut sections: Vec<Section<'_>> = Vec::new();
        for (index, raw) in text.lines().enumerate() {
            let line = raw.split("//").next().unwrap_or_default().trim();
            let fail = |reason: String| SlimestoneError::Parse { line: index + 1, reason };
            if line.is_empty() {
                continue;
            }
            if line.starts_with("slime/") {
                (view, origin) = parse_header(line).map_err(fail)?;
            } else if let Some((key, value)) = line.split_once('=') {
                let (key, value) = (key.trim(), value.trim());
                if ["x", "y", "z"].contains(&key) {
                    let axis = ["x", "y", "z"][view.axes().0];
                    if key != axis {
                        return Err(fail(format!(
                            "a {} view is cut into {axis} layers, not {key}",
                            view.word()
                        )));
                    }
                    let span = parse_span(value)
                        .ok_or_else(|| fail(format!("`{value}` is not a layer or a..b")))?;
                    sections.push(Section { span, rows: Vec::new() });
                } else if value.is_empty() {
                    return Err(fail(format!("`{key}` stands for nothing")));
                } else if is_legend_token(key) {
                    legend.insert(key.to_string(), value.to_string());
                } else {
                    return Err(fail(format!(
                        "`{key}` cannot be a legend token: use G, #, ~ or X and a number"
                    )));
                }
            } else {
                if sections.is_empty() {
                    let at = origin[view.axes().0];
                    sections.push(Section { span: (at, at), rows: Vec::new() });
                }
                let last = sections.last_mut().expect("just pushed");
                last.rows.push((index + 1, line));
            }
        }
        let mut blocks = BlockMap::new();
        for section in &sections {
            place(&mut blocks, view, origin, &legend, section.span, &section.rows)?;
        }
        Ok(Self::from_blocks_in(&blocks, view))
    }

    /// The JSON form, on one line.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("the IR is plain data")
    }

    /// Read the JSON form. Tokens are checked by [`SlimeIr::to_blocks`].
    pub fn from_json(text: &str) -> Result<Self, SlimestoneError> {
        let fail = |reason: String| SlimestoneError::Parse { line: 0, reason };
        let ir: Self = serde_json::from_str(text).map_err(|e| fail(e.to_string()))?;
        if ir.format != FORMAT {
            return Err(fail(format!("unknown format `{}`, expected {FORMAT}", ir.format)));
        }
        Ok(ir)
    }
}

struct Section<'a> {
    span: (i32, i32),
    /// One-based source line and the row on it.
    rows: Vec<(usize, &'a str)>,
}

/// The tallest run of identical layers one line may ask for.
const MAX_SPAN: i64 = 4096;

/// The edge of a Minecraft world. Keeps coordinate arithmetic in range too.
const WORLD_EDGE: i32 = 30_000_000;

fn place(
    blocks: &mut BlockMap,
    view: View,
    origin: Cell,
    legend: &BTreeMap<String, String>,
    span: (i32, i32),
    rows: &[(usize, &str)],
) -> Result<(), SlimestoneError> {
    let (depth, col, row) = view.axes();
    let fail = |line, reason| SlimestoneError::Parse { line, reason };
    if !(0..MAX_SPAN).contains(&(i64::from(span.1) - i64::from(span.0))) {
        let line = rows.first().map_or(0, |r| r.0);
        return Err(fail(line, format!("bad layer range {}..{}", span.0, span.1)));
    }
    let edge = -WORLD_EDGE..=WORLD_EDGE;
    if !origin.iter().chain([&span.0, &span.1]).all(|n| edge.contains(n)) {
        let line = rows.first().map_or(0, |r| r.0);
        return Err(fail(line, format!("a coordinate is past the world edge, {WORLD_EDGE}")));
    }
    for (index, (line, text)) in rows.iter().enumerate() {
        let down = if view.rows_descend() { rows.len() - 1 - index } else { index };
        for (across, token) in text.split_whitespace().enumerate() {
            let block = decode_builtin(view, token)
                .or_else(|| legend.get(token).map(|d| canonical_descriptor(d)))
                .ok_or_else(|| {
                    let hint = if is_legend_token(token) { " (no legend line)" } else { "" };
                    fail(*line, format!("unknown token `{token}`{hint}"))
                })?;
            for layer in span.0..=span.1 {
                let mut at = [0; 3];
                at[depth] = layer;
                at[col] = origin[col] + across as i32;
                at[row] = origin[row] + down as i32;
                blocks.set(at, &block);
            }
        }
    }
    Ok(())
}

fn parse_header(line: &str) -> Result<(View, Cell), String> {
    let mut words = line.split_whitespace();
    let format = words.next().unwrap_or_default();
    if format != FORMAT {
        return Err(format!("unknown format `{format}`, expected {FORMAT}"));
    }
    let (mut view, mut origin) = (View::Top, [0; 3]);
    for word in words {
        if let Some(at) = word.strip_prefix('@') {
            let parts: Vec<i32> = at.split(',').filter_map(|n| n.parse().ok()).collect();
            origin = parts.try_into().map_err(|_| format!("`{word}` is not @x,y,z"))?;
        } else if let Some(found) = View::ALL.into_iter().find(|v| v.word() == word) {
            view = found;
        } else if word.split('x').any(|n| n.parse::<u32>().is_err()) {
            // The size is for the reader; the rows are what counts.
            return Err(format!("`{word}` is not a view, @x,y,z, or a size"));
        }
    }
    Ok((view, origin))
}

fn parse_span(text: &str) -> Option<(i32, i32)> {
    match text.split_once("..") {
        Some((from, to)) => Some((from.trim().parse().ok()?, to.trim().parse().ok()?)),
        None => text.parse().ok().map(|at| (at, at)),
    }
}

fn summarise(blocks: &BlockMap) -> SlimeSummary {
    let mut summary = SlimeSummary { blocks: blocks.len(), ..Default::default() };
    for (at, d) in blocks.iter() {
        *summary.counts.entry(short(name(d)).to_string()).or_insert(0) += 1;
        if let Some(dir) = facing(d).filter(|_| DEVICES.iter().any(|(_, n, _)| *n == name(d))) {
            summary.devices.push(Device {
                pos: at,
                kind: short(name(d)).to_string(),
                facing: dir.name().to_string(),
            });
        }
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENGINE: &str = "slime/1 top @0,0,0 4x1x2\ny=0\n<O S  <S\n.  >S S  >O\n";

    fn blocks(list: &[(Cell, &str)]) -> BlockMap {
        list.iter().copied().collect()
    }

    /// A build using every kind of token, spread over negative space.
    fn zoo() -> BlockMap {
        let mut map = BlockMap::new();
        for (x, dir) in (-7..).zip(["up", "down", "north", "south", "east", "west"]) {
            for (z, d) in [
                "piston[facing=D]",
                "sticky_piston[facing=D,extended=true]",
                "observer[facing=D,powered=true]",
                "piston_head[facing=D]",
                "piston_head[facing=D,type=sticky]",
                "piston_head[facing=D,short=true]",
                "moving_piston[facing=D,type=normal]",
            ]
            .iter()
            .enumerate()
            {
                map.set([x, -2, z as i32], &d.replace('D', dir));
            }
        }
        for (i, d) in [
            "slime_block",
            "honey_block",
            "white_glazed_terracotta",
            "lime_glazed_terracotta[facing=east]",
            "obsidian",
            "bedrock",
            "chest[facing=west,type=single,waterlogged=false]",
            "redstone_block",
            "redstone_lamp",
            "redstone_lamp[lit=true]",
            "note_block",
            "note_block[note=3]",
            "tnt",
            "cobblestone",
            "stone",
            "redstone_wall_torch[facing=east,lit=true]",
            "oak_slab[type=top,waterlogged=false]",
            "somemod:widget[mode=a,level=2]",
        ]
        .iter()
        .enumerate()
        {
            map.set([i as i32 - 9, 3, -4], d);
        }
        map
    }

    #[test]
    fn the_documented_engine_reads_both_ways() {
        let ir = SlimeIr::parse(ENGINE).unwrap();
        assert_eq!(ir.to_text(), ENGINE);
        let map = ir.to_blocks().unwrap();
        assert_eq!(map.len(), 6);
        assert_eq!(map.get([0, 0, 0]), Some("minecraft:observer[facing=west,powered=false]"));
        assert_eq!(map.get([1, 0, 1]), Some("minecraft:sticky_piston[extended=false,facing=east]"));
        assert_eq!(ir.summary.counts["slime_block"], 2);
        assert_eq!(ir.summary.devices.len(), 4);
    }

    #[test]
    fn every_block_survives_every_view_in_text_and_json() {
        let map = zoo();
        for view in View::ALL {
            let ir = SlimeIr::from_blocks_in(&map, view);
            assert_eq!(ir.to_blocks().unwrap(), map, "{view:?}");
            let text = ir.to_text();
            let read = SlimeIr::parse(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
            assert_eq!(read, ir, "{view:?}\n{text}");
            assert_eq!(SlimeIr::from_json(&ir.to_json()).unwrap(), ir);
        }
    }

    #[test]
    fn the_legend_letter_says_how_a_piston_treats_the_block() {
        let ir = SlimeIr::from_blocks(&zoo());
        let letter = |block: &str| {
            let (token, _) = ir.legend.iter().find(|(_, d)| d.starts_with(block)).unwrap();
            token.chars().next().unwrap()
        };
        assert_eq!(letter("bedrock"), '#');
        assert_eq!(letter("chest"), '#');
        assert_eq!(letter("lime_glazed"), 'G');
        assert_eq!(letter("redstone_wall_torch"), '~');
        assert_eq!(letter("stone"), 'X');
    }

    #[test]
    fn arrows_follow_the_page_and_letters_work_everywhere() {
        let up = "minecraft:piston[extended=false,facing=up]";
        let map = blocks(&[([0, 0, 0], up)]);
        let token = |view| SlimeIr::from_blocks_in(&map, view).layers[0].rows[0].clone();
        assert_eq!(token(View::Top), "uP");
        assert_eq!(token(View::Front), "^P");
        assert_eq!(token(View::Side), "^P");
        for text in ["uP", "slime/1 front\nuP", "slime/1 front\n^P", "slime/1 side\n^P"] {
            assert_eq!(SlimeIr::parse(text).unwrap().to_blocks().unwrap(), map, "{text}");
        }
        // In a top view `^` is north, not up.
        let north = SlimeIr::parse("^P").unwrap().to_blocks().unwrap();
        assert_eq!(north.get([0, 0, 0]), Some("minecraft:piston[extended=false,facing=north]"));
    }

    #[test]
    fn repeated_layers_fold_and_unfold() {
        let mut map = BlockMap::new();
        for y in 4..=9 {
            map.set([0, y, 0], "slime_block");
            map.set([2, y, 0], "obsidian");
        }
        let ir = SlimeIr::from_blocks(&map);
        assert_eq!(ir.to_text(), "slime/1 top @0,4,0 3x6x1\ny=4..9\nS . #\n");
        assert_eq!(ir.to_blocks().unwrap(), map);
    }

    #[test]
    fn mistakes_are_reported_on_their_line() {
        for (text, line, needle) in [
            ("S\nS Q", 2, "`Q`"),
            ("S X1", 1, "no legend line"),
            ("slime/2 top", 1, "slime/2"),
            ("slime/1 top\nz=0\nS", 2, "y layers"),
            ("y=5..1\nS", 2, "range"),
            ("y=0..99999999\nS", 2, "range"),
            ("S = stone", 1, "legend token"),
            ("slime/1 @1,2\nS", 1, "@x,y,z"),
            ("slime/1 @2147483647,0,0\nS S", 2, "world edge"),
            ("y=-2147483648\nS", 2, "world edge"),
            ("X1 =\nX1", 1, "nothing"),
        ] {
            match SlimeIr::parse(text) {
                Err(SlimestoneError::Parse { line: at, reason }) => {
                    assert_eq!(at, line, "{text:?}: {reason}");
                    assert!(reason.contains(needle), "{text:?}: {reason}");
                }
                other => panic!("{text:?} gave {other:?}"),
            }
        }
        assert!(SlimeIr::from_json("{\"format\":\"slime/9\"}").is_err());
    }

    #[test]
    fn an_empty_build_is_an_empty_page() {
        let ir = SlimeIr::from_blocks(&BlockMap::new());
        assert_eq!(ir.size, [0; 3]);
        assert_eq!(SlimeIr::parse(&ir.to_text()).unwrap(), ir);
        assert!(ir.to_blocks().unwrap().is_empty());
    }

    #[test]
    fn text_is_a_tenth_of_the_schematic() {
        let map = SlimeIr::parse(ENGINE).unwrap().to_blocks().unwrap();
        let text = SlimeIr::from_blocks(&map).to_text().len();
        let (snbt, _) = map.to_snbt();
        let list = serde_json::to_string(&map).unwrap();
        assert!(snbt.len() >= 10 * text, "SNBT {} vs text {text}", snbt.len());
        assert!(list.len() >= 5 * text, "block list {} vs text {text}", list.len());
    }
}
