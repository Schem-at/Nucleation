//! Insign integration: annotation extraction, compilation and authoring.
//!
//! An Insign program is a set of `(position, text)` tuples. In a schematic the
//! text lives on one of two carriers:
//!
//! - **Signs** — compact port declarations, limited to four short lines.
//! - **Books** — written or writable books inside any container (`Items`) or on
//!   a lectern (`Book`). A book has no practical size limit, so whole test
//!   suites fit in one. The tuple position is the *container's* position, so
//!   `rc(..)` coordinates in a book are relative to the block that holds it.
//!
//! Both item encodings are read: 1.20.5+ components
//! (`components."minecraft:written_book_content".pages`) and the legacy
//! `tag.pages` list. A book is treated as Insign only when its text starts with
//! a statement (`@`, `#`) or a comment (`;`), so lore books are left alone.
use crate::block_entity::BlockEntity;
use crate::nbt::{NbtMap, NbtValue};
use crate::universal_schematic::UniversalSchematic;
use crate::BlockState;
use insign::lexer::{filter_comments, split_statements};
use insign::{DslMap, Error as CompileError, ParseError};
use serde_json::Value as JsonValue;
use std::collections::HashMap;

/// Sign input for Insign compilation
#[derive(Debug, Clone)]
pub struct SignInput {
    pub pos: [i32; 3],
    pub text: String,
}

/// Position tuple [x, y, z] for Insign compatibility
pub type InsignPos = [i32; 3];

/// Which block carried an Insign text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsignCarrier {
    /// The front of a sign.
    Sign,
    /// A book in a container slot, or on a lectern (`slot: None`).
    Book {
        slot: Option<i32>,
        title: Option<String>,
    },
}

/// One Insign text together with the block that carries it.
#[derive(Debug, Clone)]
pub struct InsignText {
    pub pos: InsignPos,
    pub text: String,
    pub carrier: InsignCarrier,
}

/// Flatten a JSON text component to its plain text.
fn json_component_text(json: &JsonValue) -> String {
    match json {
        JsonValue::String(s) => s.clone(),
        JsonValue::Array(parts) => parts.iter().map(json_component_text).collect(),
        JsonValue::Object(map) => {
            let mut out = map
                .get("text")
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_string();
            if let Some(extra) = map.get("extra") {
                out.push_str(&json_component_text(extra));
            }
            out
        }
        _ => String::new(),
    }
}

/// Flatten a text component stored in NBT to its plain text.
///
/// Up to 1.21.4 components are JSON *strings*; from 1.21.5 they are NBT
/// (a bare string is literal text). A string that parses as a JSON component
/// is the former, anything else is literal.
fn component_text(value: &NbtValue) -> String {
    match value {
        NbtValue::String(s) => match serde_json::from_str::<JsonValue>(s) {
            Ok(json) if json.is_string() || json.is_object() || json.is_array() => {
                json_component_text(&json)
            }
            _ => s.clone(),
        },
        NbtValue::List(parts) => parts.iter().map(component_text).collect(),
        NbtValue::Compound(map) => {
            let mut out = map.get("text").map(component_text).unwrap_or_default();
            if let Some(extra) = map.get("extra") {
                out.push_str(&component_text(extra));
            }
            out
        }
        _ => String::new(),
    }
}

/// Extract sign text from a block entity
fn extract_sign_text(block_entity: &BlockEntity) -> Option<String> {
    // Modern format (1.20+): front_text.messages
    let mut lines: Vec<String> = block_entity
        .nbt
        .get("front_text")
        .and_then(|front| front.as_compound())
        .and_then(|front| front.get("messages"))
        .map(|messages| match messages {
            NbtValue::List(list) => list.iter().map(component_text).collect(),
            _ => Vec::new(),
        })
        .unwrap_or_default();
    lines.retain(|line| !line.is_empty());

    // Legacy format (1.7-1.19): Text1..Text4
    if lines.is_empty() {
        lines = (1..=4)
            .filter_map(|i| block_entity.nbt.get(&format!("Text{i}")))
            .map(component_text)
            .filter(|line| !line.is_empty())
            .collect();
    }

    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn is_sign(block_entity: &BlockEntity) -> bool {
    // Writers use both the block entity type and the actual block ID.
    let id = block_entity.id.as_str();
    matches!(
        id.strip_prefix("minecraft:").unwrap_or(id),
        "sign" | "wall_sign" | "hanging_sign" | "wall_hanging_sign"
    ) || crate::blockpedia::physics::descriptor(id)
        .is_some_and(|s| s.has_tag("minecraft:all_signs"))
}

/// One page: `{raw: <component>}` (filterable form), or the component itself.
fn page_text(page: &NbtValue, literal: bool) -> String {
    let raw = page
        .as_compound()
        .and_then(|page| page.get("raw"))
        .unwrap_or(page);
    match raw {
        // Writable books hold plain text, never components.
        NbtValue::String(s) if literal => s.clone(),
        other => component_text(other),
    }
}

/// Title and text of a book item, in either item encoding.
fn book_text(item: &NbtMap) -> Option<(Option<String>, String)> {
    let id = item.get("id")?.as_string()?;
    let written = match id.strip_prefix("minecraft:").unwrap_or(id) {
        "written_book" => true,
        "writable_book" => false,
        _ => return None,
    };
    let component = if written {
        "written_book_content"
    } else {
        "writable_book_content"
    };
    // 1.20.5+ components, else the legacy item tag.
    let content = item
        .get("components")
        .and_then(NbtValue::as_compound)
        .and_then(|c| {
            c.get(&format!("minecraft:{component}"))
                .or_else(|| c.get(component))
        })
        .or_else(|| item.get("tag"))
        .and_then(NbtValue::as_compound)?;
    let Some(NbtValue::List(pages)) = content.get("pages") else {
        return None;
    };
    let title = content
        .get("title")
        .map(|t| page_text(t, true))
        .filter(|t| !t.is_empty());
    let pages: Vec<String> = pages.iter().map(|p| page_text(p, !written)).collect();
    Some((title, pages.join("\n")))
}

/// Whether a book's text is an Insign program rather than prose.
fn is_insign_program(text: &str) -> bool {
    text.trim_start().starts_with(['@', '#', ';'])
}

fn books_of(block_entity: &BlockEntity, out: &mut Vec<InsignText>) {
    let mut push = |item: &NbtMap, slot: Option<i32>| {
        if let Some((title, text)) = book_text(item).filter(|(_, text)| is_insign_program(text)) {
            let (x, y, z) = block_entity.position;
            out.push(InsignText {
                pos: [x, y, z],
                text,
                carrier: InsignCarrier::Book { slot, title },
            });
        }
    };
    if let Some(book) = block_entity.nbt.get("Book").and_then(NbtValue::as_compound) {
        push(book, None);
    }
    if let Some(NbtValue::List(items)) = block_entity.nbt.get("Items") {
        for item in items.iter().filter_map(NbtValue::as_compound) {
            let slot = item.get("Slot").and_then(|slot| match slot {
                NbtValue::Byte(b) => Some(i32::from(*b)),
                other => other.as_i32(),
            });
            push(item, slot);
        }
    }
}

/// Every Insign text in the schematic — signs and books — with its carrier.
///
/// Ordered by position, then sign before books, then container slot, so
/// anonymous region ids are stable.
pub fn extract_insign(schematic: &UniversalSchematic) -> Vec<InsignText> {
    let mut texts = Vec::new();
    for region in schematic.get_all_regions().values() {
        for (pos, block_entity) in region.block_entities.iter() {
            if is_sign(block_entity) {
                if let Some(text) = extract_sign_text(block_entity) {
                    texts.push(InsignText {
                        pos: [pos.0, pos.1, pos.2],
                        text,
                        carrier: InsignCarrier::Sign,
                    });
                }
            } else {
                let from = texts.len();
                books_of(block_entity, &mut texts);
                for text in &mut texts[from..] {
                    text.pos = [pos.0, pos.1, pos.2];
                }
            }
        }
    }
    texts.sort_by_key(|t| {
        let slot = match &t.carrier {
            InsignCarrier::Sign => -2,
            InsignCarrier::Book { slot, .. } => slot.unwrap_or(-1),
        };
        (t.pos, slot)
    });
    texts
}

/// Extract every Insign tuple — sign text and Insign books — from a schematic.
///
/// See [`extract_insign`] for the variant that reports the carrier.
pub fn extract_signs(schematic: &UniversalSchematic) -> Vec<SignInput> {
    extract_insign(schematic)
        .into_iter()
        .map(|t| SignInput {
            pos: t.pos,
            text: t.text,
        })
        .collect()
}

/// Remove the blocks that exist only to carry Insign: every sign with text,
/// and every container or lectern whose whole content is Insign books.
///
/// A container that also holds other items is part of the machine (a comparator
/// may be reading it) and is left untouched.
pub fn strip_insign(schematic: &mut UniversalSchematic) {
    let carriers = extract_insign(schematic);
    let air = BlockState::new("minecraft:air");
    for text in &carriers {
        let [x, y, z] = text.pos;
        if matches!(text.carrier, InsignCarrier::Book { .. }) {
            let books = carriers.iter().filter(|c| c.pos == text.pos).count();
            let pos = crate::block_position::BlockPosition { x, y, z };
            let items = schematic
                .get_block_entity_owned(pos)
                .map(|be| match be.nbt.get("Items") {
                    Some(NbtValue::List(items)) => items.len(),
                    _ => 1,
                })
                .unwrap_or(0);
            if items > books {
                continue;
            }
        }
        schematic.set_block(x, y, z, &air);
        schematic.remove_block_entity((x, y, z));
    }
}

// ---------------------------------------------------------------- authoring

/// Lines and characters that fit one book page in the vanilla book screen.
const PAGE_LINES: usize = 14;
const PAGE_LINE_CHARS: usize = 19;

/// Split an Insign program into book pages at line boundaries.
///
/// Pages are re-joined with a newline on extraction, so the split is lossless.
/// A single line longer than a page stays whole: it is still read back exactly,
/// the book screen just clips it.
pub fn paginate(text: &str) -> Vec<String> {
    let mut pages: Vec<Vec<&str>> = vec![Vec::new()];
    let mut used = 0;
    for line in text.lines() {
        let height = line.chars().count().div_ceil(PAGE_LINE_CHARS).max(1);
        if used > 0 && used + height > PAGE_LINES {
            pages.push(Vec::new());
            used = 0;
        }
        used += height;
        pages.last_mut().expect("never empty").push(line);
    }
    pages.into_iter().map(|p| p.join("\n")).collect()
}

fn string(value: impl Into<String>) -> NbtValue {
    NbtValue::String(value.into())
}

fn compound<const N: usize>(entries: [(&str, NbtValue); N]) -> NbtValue {
    let mut map = NbtMap::new();
    for (key, value) in entries {
        map.insert(key.to_string(), value);
    }
    NbtValue::Compound(map)
}

fn json_text(text: &str) -> String {
    JsonValue::String(text.to_string()).to_string()
}

/// A written book holding an Insign program, in the 1.20.5–1.21.4 item format.
pub fn insign_book(title: &str, text: &str) -> NbtValue {
    let pages = paginate(text)
        .iter()
        .map(|page| compound([("raw", string(json_text(page)))]))
        .collect();
    let content = compound([
        ("title", compound([("raw", string(title))])),
        ("author", string("Nucleation")),
        ("pages", NbtValue::List(pages)),
    ]);
    compound([
        ("id", string("minecraft:written_book")),
        ("count", NbtValue::Int(1)),
        (
            "components",
            compound([("minecraft:written_book_content", content)]),
        ),
    ])
}

/// Place a chest holding one Insign book per `(title, program)`.
pub fn place_insign_chest(
    schematic: &mut UniversalSchematic,
    pos: InsignPos,
    facing: &str,
    books: &[(&str, &str)],
) -> Result<(), String> {
    let [x, y, z] = pos;
    schematic.set_block_from_string(
        x,
        y,
        z,
        &format!("minecraft:chest[facing={facing},type=single,waterlogged=false]"),
    )?;
    let items = books
        .iter()
        .enumerate()
        .map(|(slot, (title, text))| {
            let mut item = insign_book(title, text);
            if let NbtValue::Compound(map) = &mut item {
                map.insert("Slot".to_string(), NbtValue::Byte(slot as i8));
            }
            item
        })
        .collect();
    let mut chest = BlockEntity::new("minecraft:chest".to_string(), (x, y, z));
    chest
        .nbt_mut()
        .insert("Items".to_string(), NbtValue::List(items));
    schematic.set_block_entity(crate::block_position::BlockPosition { x, y, z }, chest);
    Ok(())
}

/// Place a lectern displaying one Insign book.
pub fn place_insign_lectern(
    schematic: &mut UniversalSchematic,
    pos: InsignPos,
    facing: &str,
    title: &str,
    text: &str,
) -> Result<(), String> {
    let [x, y, z] = pos;
    schematic.set_block_from_string(
        x,
        y,
        z,
        &format!("minecraft:lectern[facing={facing},has_book=true,powered=false]"),
    )?;
    let mut lectern = BlockEntity::new("minecraft:lectern".to_string(), (x, y, z));
    lectern
        .nbt_mut()
        .insert("Book".to_string(), insign_book(title, text));
    lectern
        .nbt_mut()
        .insert("Page".to_string(), NbtValue::Int(0));
    schematic.set_block_entity(crate::block_position::BlockPosition { x, y, z }, lectern);
    Ok(())
}

/// Place a standing sign with up to four lines of Insign text.
pub fn place_insign_sign(
    schematic: &mut UniversalSchematic,
    pos: InsignPos,
    rotation: u8,
    text: &str,
) -> Result<(), String> {
    let [x, y, z] = pos;
    let mut lines: Vec<&str> = text.lines().collect();
    if lines.len() > 4 {
        return Err(format!("a sign holds 4 lines, got {}", lines.len()));
    }
    lines.resize(4, "");
    schematic.set_block_from_string(
        x,
        y,
        z,
        &format!("minecraft:oak_sign[rotation={rotation},waterlogged=false]"),
    )?;
    let side = |lines: &[&str]| {
        compound([
            (
                "messages",
                NbtValue::List(lines.iter().map(|l| string(json_text(l))).collect()),
            ),
            ("color", string("black")),
            ("has_glowing_text", NbtValue::Byte(0)),
        ])
    };
    let mut sign = BlockEntity::new("minecraft:sign".to_string(), (x, y, z));
    let nbt = sign.nbt_mut();
    nbt.insert("front_text".to_string(), side(&lines));
    nbt.insert("back_text".to_string(), side(&[""; 4]));
    nbt.insert("is_waxed".to_string(), NbtValue::Byte(1));
    schematic.set_block_entity(crate::block_position::BlockPosition { x, y, z }, sign);
    Ok(())
}

/// Compile sign texts with the `insign` crate, refusing first what it cannot take.
///
/// Sign text comes from players and from uploaded files. `insign` 0.1.1 never
/// returns from a malformed JSON array or object, slices text at character
/// positions as if they were byte positions, adds coordinates without checks,
/// calls itself for every nested parenthesis and `+`, and copies a region's
/// boxes at every mention, so that `@b=a+a`, `@c=b+b`, ... doubles each line.
pub fn compile_signs(signs: &[([i32; 3], String)]) -> Result<DslMap, CompileError> {
    let mut checked = Vec::with_capacity(signs.len());
    let mut regions = Regions::default();
    for (pos, text) in signs {
        if pos.iter().any(|v| v.unsigned_abs() > MAX_COORDINATE) {
            return Err(refuse("a sign inside the world", &format!("{pos:?}"), 0));
        }
        let text = filter_comments(text);
        let mut kept = String::with_capacity(text.len());
        let mut statements = Vec::new();
        for statement in split_statements(&text) {
            let statement = match statement.text.trim_start().as_bytes().first() {
                Some(b'#') => check_metadata(statement.text)?,
                Some(b'@') => regions.check_geometry(statement.text)?,
                _ => statement.text,
            };
            kept.push_str(statement);
            // `split_statements` breaks before a `#` or `@`, wherever it stands.
            kept.push('\n');
            statements.push(statement.trim());
        }
        // `insign` splits the text again. With a stray bracket or quote in a name it
        // would find other statements than the ones checked here.
        let again = filter_comments(&kept);
        let again = split_statements(&again).into_iter().map(|s| s.text.trim());
        if !again
            .filter(|s| !s.is_empty())
            .eq(statements.into_iter().filter(|s| !s.is_empty()))
        {
            return Err(refuse("matching brackets and quotes", text.trim(), 0));
        }
        checked.push((*pos, kept));
    }
    regions.check_growth()?;
    insign::compile(&checked)
}

/// `insign` adds a sign's position to its coordinates: the sum of two this large fits.
const MAX_COORDINATE: u32 = 1_000_000_000;

fn refuse(expected: &'static str, found: &str, position: usize) -> CompileError {
    let found = found.chars().take(40).collect();
    CompileError::Parser(ParseError::Expected {
        expected,
        found,
        position,
    })
}

/// `#[target:]key=<json>`: the statement up to the end of its value. Anything may
/// follow the value, such as a `//` comment.
fn check_metadata(statement: &str) -> Result<&str, CompileError> {
    let equals = statement.find('=');
    let key = &statement[..equals.unwrap_or(statement.len())];
    if !key.is_ascii() || key.len() > 1024 {
        return Err(refuse("a short ASCII metadata key", key, 0));
    }
    let Some(equals) = equals else {
        return Ok(statement);
    };
    let value = &statement[equals + 1..];
    let mut values = serde_json::Deserializer::from_str(value).into_iter::<JsonValue>();
    match values.next() {
        Some(Ok(_)) => Ok(&statement[..equals + 1 + values.byte_offset()]),
        _ => Err(refuse("a JSON value", value.trim(), equals + 1)),
    }
}

/// What each region is made of, to know how large the result will be before
/// it is built.
#[derive(Default)]
struct Regions {
    boxes: HashMap<String, usize>,
    mentions: HashMap<String, Vec<String>>,
}

impl Regions {
    const MAX_DEPTH: usize = 64;
    const MAX_TERMS: usize = 256;
    const MAX_BOXES: usize = 1_000_000;

    fn check_geometry<'a>(&mut self, statement: &'a str) -> Result<&'a str, CompileError> {
        if !statement.trim_end().is_ascii() {
            return Err(refuse("ASCII region names", statement, 0));
        }
        let mut depth = 0usize;
        for (position, c) in statement.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                _ => {}
            }
            if depth > Self::MAX_DEPTH {
                return Err(refuse("at most 64 nested parentheses", "(", position));
            }
        }
        for number in statement
            .split('[')
            .skip(1)
            .flat_map(|v| v.split([',', ']']))
        {
            let far = |v: i64| v.unsigned_abs() > u64::from(MAX_COORDINATE);
            if number.trim().parse().is_ok_and(far) {
                return Err(refuse("a coordinate inside the world", number, 0));
            }
        }
        let Some((name, body)) = statement.trim_start()[1..].split_once('=') else {
            return Ok(statement);
        };
        let name = name.trim().trim_end_matches('+').trim_end();
        let body = body.trim_start();
        if body.starts_with("rc(") || body.starts_with("ac(") {
            *self.boxes.entry(name.to_string()).or_default() += 1;
            return Ok(statement);
        }
        let terms = body
            .split(['+', '(', ')'])
            .map(str::trim)
            .filter(|term| !term.is_empty());
        let mentions = self.mentions.entry(name.to_string()).or_default();
        mentions.extend(terms.map(str::to_string));
        if mentions.len() > Self::MAX_TERMS {
            return Err(refuse("at most 256 regions in an expression", name, 0));
        }
        Ok(statement)
    }

    fn check_growth(&self) -> Result<(), CompileError> {
        let mut sizes = HashMap::new();
        let mut total = 0usize;
        for name in self.mentions.keys() {
            total = total.saturating_add(self.size_of(name, 0, &mut sizes)?);
        }
        if total > Self::MAX_BOXES {
            return Err(refuse("regions of at most 1000000 boxes", "more", 0));
        }
        Ok(())
    }

    /// How many boxes a region ends up with. One that contains itself counts as empty:
    /// `insign` reports the cycle by name.
    fn size_of<'a>(
        &'a self,
        name: &'a str,
        depth: usize,
        sizes: &mut HashMap<&'a str, usize>,
    ) -> Result<usize, CompileError> {
        if let Some(&size) = sizes.get(name) {
            return Ok(size);
        }
        if depth > Self::MAX_DEPTH {
            return Err(refuse("at most 64 regions built on one another", name, 0));
        }
        sizes.insert(name, 0);
        let mut size = self.boxes.get(name).copied().unwrap_or(0);
        for mention in self.mentions.get(name).into_iter().flatten() {
            size = size.saturating_add(self.size_of(mention, depth + 1, sizes)?);
        }
        sizes.insert(name, size);
        Ok(size)
    }
}

/// Compile Insign data from sign inputs
/// Returns raw Insign compilation result as JSON
pub fn compile_insign(signs: Vec<SignInput>) -> Result<JsonValue, CompileError> {
    // Convert SignInput to the tuple format expected by insign::compile
    let sign_tuples: Vec<([i32; 3], String)> = signs.into_iter().map(|s| (s.pos, s.text)).collect();

    let result = compile_signs(&sign_tuples)?;
    Ok(serde_json::to_value(result).expect("Failed to serialize Insign output"))
}

/// Compile Insign from a schematic and return the result.
///
/// Decorative signs whose text is not an Insign program (e.g. `"by @bob"` or
/// plain labels/handles that fail Insign syntax parsing on their own) are
/// skipped instead of rejecting the entire schematic. Cross-sign references
/// (e.g. `@core=a+b`) still pass individual syntax checks and are compiled
/// together.
pub fn compile_schematic_insign(schematic: &UniversalSchematic) -> Result<JsonValue, CompileError> {
    let candidates: Vec<SignInput> = extract_signs(schematic)
        .into_iter()
        .filter(|sign| {
            if !is_insign_program(&sign.text) {
                return false;
            }
            // Keep any sign that parses as valid Insign syntax, even if it
            // references regions declared on other signs (`UndefinedRegion`, etc.).
            !matches!(
                compile_signs(&[(sign.pos, sign.text.clone())]),
                Err(CompileError::Parser(_))
            )
        })
        .collect();
    compile_insign(candidates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_entity::BlockEntity;

    use crate::utils::NbtValue;

    // ====================================================================================
    // SIGN EXTRACTION TESTS
    // ====================================================================================

    #[test]
    fn test_extract_sign_text_legacy_format() {
        let mut block_entity = BlockEntity::new("minecraft:sign".to_string(), (0, 0, 0));

        // Add legacy sign text (1.7-1.19)
        block_entity.nbt_mut().insert(
            "Text1".to_string(),
            NbtValue::String(r#"{"text":"Hello"}"#.to_string()),
        );
        block_entity.nbt_mut().insert(
            "Text2".to_string(),
            NbtValue::String(r#"{"text":"World"}"#.to_string()),
        );

        let text = extract_sign_text(&block_entity);
        assert_eq!(text, Some("Hello\nWorld".to_string()));
    }

    #[test]
    fn test_extract_sign_text_empty_lines() {
        let mut block_entity = BlockEntity::new("minecraft:sign".to_string(), (5, 10, 15));

        // Sign with empty lines
        block_entity.nbt_mut().insert(
            "Text1".to_string(),
            NbtValue::String(r#"{"text":"Line1"}"#.to_string()),
        );
        block_entity.nbt_mut().insert(
            "Text2".to_string(),
            NbtValue::String(r#"{"text":""}"#.to_string()),
        );
        block_entity.nbt_mut().insert(
            "Text3".to_string(),
            NbtValue::String(r#"{"text":"Line3"}"#.to_string()),
        );

        let text = extract_sign_text(&block_entity);
        assert_eq!(text, Some("Line1\nLine3".to_string()));
    }

    #[test]
    fn test_extract_sign_text_all_empty() {
        let mut block_entity = BlockEntity::new("minecraft:sign".to_string(), (0, 0, 0));

        // All empty lines
        block_entity.nbt_mut().insert(
            "Text1".to_string(),
            NbtValue::String(r#"{"text":""}"#.to_string()),
        );
        block_entity.nbt_mut().insert(
            "Text2".to_string(),
            NbtValue::String(r#"{"text":""}"#.to_string()),
        );

        let text = extract_sign_text(&block_entity);
        assert_eq!(text, None);
    }

    #[test]
    fn test_extract_sign_text_no_nbt() {
        let block_entity = BlockEntity::new("minecraft:sign".to_string(), (0, 0, 0));
        let text = extract_sign_text(&block_entity);
        assert_eq!(text, None);
    }

    #[test]
    fn test_extract_signs_from_schematic() {
        let mut schematic = UniversalSchematic::new("Test".to_string());

        // Add a sign block entity with Insign annotations
        let mut sign = BlockEntity::new("minecraft:sign".to_string(), (10, 64, 10));
        sign.nbt_mut().insert(
            "Text1".to_string(),
            NbtValue::String(r#"{"text":"@rc([0,0,0],"}"#.to_string()),
        );
        sign.nbt_mut().insert(
            "Text2".to_string(),
            NbtValue::String(r#"{"text":"[3,2,1])"}"#.to_string()),
        );
        sign.nbt_mut().insert(
            "Text3".to_string(),
            NbtValue::String("{\"text\":\"#doc.label=\"\"}".to_string()),
        );
        sign.nbt_mut().insert(
            "Text4".to_string(),
            NbtValue::String(r#"{"text":"\"Patch A\""}"#.to_string()),
        );

        let pos = sign.position;
        schematic.default_region.block_entities.insert(pos, sign);

        let signs = extract_signs(&schematic);
        assert_eq!(signs.len(), 1);
        assert_eq!(signs[0].pos, [10, 64, 10]);
        assert!(signs[0].text.contains("@rc"));
        assert!(signs[0].text.contains("Patch A"));
    }

    #[test]
    fn test_extract_signs_multiple_signs() {
        let mut schematic = UniversalSchematic::new("Test".to_string());

        // Add first sign
        let mut sign1 = BlockEntity::new("minecraft:sign".to_string(), (0, 0, 0));
        sign1.nbt_mut().insert(
            "Text1".to_string(),
            NbtValue::String(r#"{"text":"@region1"}"#.to_string()),
        );
        let pos1 = sign1.position;
        schematic.default_region.block_entities.insert(pos1, sign1);

        // Add second sign
        let mut sign2 = BlockEntity::new("minecraft:wall_sign".to_string(), (10, 5, 20));
        sign2.nbt_mut().insert(
            "Text1".to_string(),
            NbtValue::String(r#"{"text":"@region2"}"#.to_string()),
        );
        let pos2 = sign2.position;
        schematic.default_region.block_entities.insert(pos2, sign2);

        let signs = extract_signs(&schematic);
        assert_eq!(signs.len(), 2);
        assert_eq!(signs[0].pos, [0, 0, 0]);
        assert_eq!(signs[1].pos, [10, 5, 20]);
    }

    #[test]
    fn test_extract_signs_no_signs() {
        let schematic = UniversalSchematic::new("Test".to_string());
        let signs = extract_signs(&schematic);
        assert_eq!(signs.len(), 0);
    }

    // ====================================================================================
    // INSIGN COMPILATION TESTS
    // ====================================================================================

    #[test]
    fn test_compile_insign_empty() {
        let signs = vec![];
        let result = compile_insign(signs);
        assert!(result.is_ok());

        let json = result.unwrap();
        assert!(json.as_object().unwrap().is_empty());
    }

    #[test]
    fn test_compile_insign_basic_anonymous_region() {
        // Test: Basic anonymous region with metadata (from fixture a_basic.json)
        let signs = vec![SignInput {
            pos: [10, 64, 10],
            text: "@rc([0,0,0],[3,2,1])\n#doc.label=\"Patch A\"".to_string(),
        }];

        let result = compile_insign(signs);
        assert!(result.is_ok(), "Should compile successfully");

        let json = result.unwrap();
        let regions = json.as_object().unwrap();

        // Should have anonymous region
        assert!(
            regions.contains_key("__anon_0_0"),
            "Should have anonymous region"
        );

        let anon_region = regions.get("__anon_0_0").unwrap();

        // Check bounding boxes
        let boxes = anon_region
            .get("bounding_boxes")
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(boxes.len(), 1);
        let bbox = boxes[0].as_array().unwrap();
        assert_eq!(bbox[0].as_array().unwrap(), &vec![10, 64, 10]); // Absolute position
        assert_eq!(bbox[1].as_array().unwrap(), &vec![13, 66, 11]); // Absolute end

        // Check metadata
        let metadata = anon_region.get("metadata").unwrap().as_object().unwrap();
        assert_eq!(
            metadata.get("doc.label").unwrap().as_str().unwrap(),
            "Patch A"
        );
    }

    #[test]
    fn test_compile_insign_named_accumulator() {
        // Test: Named region as accumulator across multiple signs (from b_named_multi.json)
        let signs = vec![
            SignInput {
                pos: [0, 64, 0],
                text: "@cpu.core=rc([100,70,-20],[104,72,-18])\n#cpu.core:logic.clock_hz=4"
                    .to_string(),
            },
            SignInput {
                pos: [10, 64, 10],
                text: "@cpu.core=rc([100,73,-20],[104,75,-18])\n#cpu.core:logic.cache_mb=2"
                    .to_string(),
            },
        ];

        let result = compile_insign(signs);
        assert!(result.is_ok(), "Should compile accumulator regions");

        let json = result.unwrap();
        let regions = json.as_object().unwrap();

        // Should have single cpu.core region with accumulated boxes
        assert!(regions.contains_key("cpu.core"));
        let core = regions.get("cpu.core").unwrap();

        let boxes = core.get("bounding_boxes").unwrap().as_array().unwrap();
        assert_eq!(boxes.len(), 2, "Should have 2 bounding boxes");

        // Check metadata (both keys should be present)
        let metadata = core.get("metadata").unwrap().as_object().unwrap();
        assert_eq!(metadata.get("logic.clock_hz").unwrap().as_i64().unwrap(), 4);
        assert_eq!(metadata.get("logic.cache_mb").unwrap().as_i64().unwrap(), 2);
    }

    #[test]
    fn test_compile_insign_wildcards_and_global() {
        // Test: Wildcards and $global metadata (from c_wildcards_global.json)
        let signs = vec![
            SignInput {
                pos: [0, 64, 0],
                text: "@cpu.unit1=rc([0,0,0],[2,2,2])\n#cpu.*:logic.clock_hz=4".to_string(),
            },
            SignInput {
                pos: [10, 64, 10],
                text: "@cpu.unit2=rc([5,0,0],[7,2,2])\n#$global:io.bus_width=8".to_string(),
            },
        ];

        let result = compile_insign(signs);
        assert!(result.is_ok());

        let json = result.unwrap();
        let regions = json.as_object().unwrap();

        // Check $global
        assert!(regions.contains_key("$global"));
        let global = regions.get("$global").unwrap();
        assert!(
            global.get("bounding_boxes").is_none(),
            "$global should have no boxes"
        );
        let global_meta = global.get("metadata").unwrap().as_object().unwrap();
        assert_eq!(
            global_meta.get("io.bus_width").unwrap().as_i64().unwrap(),
            8
        );

        // Check wildcard
        assert!(regions.contains_key("cpu.*"));
        let wildcard = regions.get("cpu.*").unwrap();
        assert!(
            wildcard.get("bounding_boxes").is_none(),
            "Wildcard should have no boxes"
        );
        let wildcard_meta = wildcard.get("metadata").unwrap().as_object().unwrap();
        assert_eq!(
            wildcard_meta
                .get("logic.clock_hz")
                .unwrap()
                .as_i64()
                .unwrap(),
            4
        );

        // Check that named regions inherit wildcard metadata
        let unit1 = regions.get("cpu.unit1").unwrap();
        let unit1_meta = unit1.get("metadata").unwrap().as_object().unwrap();
        assert_eq!(
            unit1_meta.get("logic.clock_hz").unwrap().as_i64().unwrap(),
            4,
            "unit1 should inherit clock_hz from cpu.*"
        );

        let unit2 = regions.get("cpu.unit2").unwrap();
        let unit2_meta = unit2.get("metadata").unwrap().as_object().unwrap();
        assert_eq!(
            unit2_meta.get("logic.clock_hz").unwrap().as_i64().unwrap(),
            4,
            "unit2 should inherit clock_hz from cpu.*"
        );
    }

    #[test]
    fn test_compile_insign_union_expression() {
        // Test: Boolean union expression (from d_union_expr.json)
        let signs = vec![
            SignInput {
                pos: [0, 64, 0],
                text: "@a=rc([0,0,0],[1,1,1])".to_string(),
            },
            SignInput {
                pos: [0, 64, 0],
                text: "@b=rc([2,0,0],[3,1,1])".to_string(),
            },
            SignInput {
                pos: [0, 64, 0],
                text: "@core=a+b\n#core:desc=\"Combined regions\"".to_string(),
            },
        ];

        let result = compile_insign(signs);
        assert!(result.is_ok());

        let json = result.unwrap();
        let regions = json.as_object().unwrap();

        // Should have all three regions
        assert!(regions.contains_key("a"));
        assert!(regions.contains_key("b"));
        assert!(regions.contains_key("core"));

        // core should have boxes from both a and b
        let core = regions.get("core").unwrap();
        let boxes = core.get("bounding_boxes").unwrap().as_array().unwrap();
        assert_eq!(boxes.len(), 2, "Union should combine both bounding boxes");

        // Check metadata
        let metadata = core.get("metadata").unwrap().as_object().unwrap();
        assert_eq!(
            metadata.get("desc").unwrap().as_str().unwrap(),
            "Combined regions"
        );
    }

    #[test]
    fn test_compile_insign_relative_coordinates() {
        // Test: Relative coordinates (rc) are converted to absolute
        let signs = vec![SignInput {
            pos: [100, 50, 200],
            text: "@test=rc([10,5,15],[20,10,25])".to_string(),
        }];

        let result = compile_insign(signs);
        assert!(result.is_ok());

        let json = result.unwrap();
        let regions = json.as_object().unwrap();
        let test_region = regions.get("test").unwrap();

        let boxes = test_region
            .get("bounding_boxes")
            .unwrap()
            .as_array()
            .unwrap();
        let bbox = boxes[0].as_array().unwrap();

        // rc coordinates should be offset by sign position
        assert_eq!(bbox[0].as_array().unwrap(), &vec![110, 55, 215]); // 100+10, 50+5, 200+15
        assert_eq!(bbox[1].as_array().unwrap(), &vec![120, 60, 225]); // 100+20, 50+10, 200+25
    }

    #[test]
    fn test_compile_insign_absolute_coordinates() {
        // Test: Absolute coordinates (ac) are not affected by sign position
        let signs = vec![SignInput {
            pos: [100, 50, 200],
            text: "@test=ac([10,5,15],[20,10,25])".to_string(),
        }];

        let result = compile_insign(signs);
        assert!(result.is_ok());

        let json = result.unwrap();
        let regions = json.as_object().unwrap();
        let test_region = regions.get("test").unwrap();

        let boxes = test_region
            .get("bounding_boxes")
            .unwrap()
            .as_array()
            .unwrap();
        let bbox = boxes[0].as_array().unwrap();

        // ac coordinates should remain absolute
        assert_eq!(bbox[0].as_array().unwrap(), &vec![10, 5, 15]);
        assert_eq!(bbox[1].as_array().unwrap(), &vec![20, 10, 25]);
    }

    // ====================================================================================
    // INTEGRATION TESTS
    // ====================================================================================

    #[test]
    fn test_full_schematic_to_insign_pipeline() {
        // End-to-end test: Create schematic with signs → extract → compile
        let mut schematic = UniversalSchematic::new("Test Redstone Bot".to_string());

        // Add sign with custom IO annotations
        let mut sign = BlockEntity::new("minecraft:sign".to_string(), (0, 0, 0));
        sign.nbt_mut().insert(
            "Text1".to_string(),
            NbtValue::String(r#"{"text":"@io.input_a"}"#.to_string()),
        );
        sign.nbt_mut().insert(
            "Text2".to_string(),
            NbtValue::String(r#"{"text":"=rc([0,1,0],"}"#.to_string()),
        );
        sign.nbt_mut().insert(
            "Text3".to_string(),
            NbtValue::String(r#"{"text":"[0,1,0])"}"#.to_string()),
        );
        sign.nbt_mut().insert(
            "Text4".to_string(),
            NbtValue::String("{\"text\":\"#io.type=\\\"i\\\"\"}".to_string()),
        );
        let pos = sign.position;
        schematic.default_region.block_entities.insert(pos, sign);

        // Extract and compile
        let result = compile_schematic_insign(&schematic);
        assert!(result.is_ok());

        let json = result.unwrap();
        let regions = json.as_object().unwrap();

        // Should have the io.input_a region
        let input_a_key = "io.input_a";
        assert!(regions.contains_key(input_a_key));
        let input = regions.get(input_a_key).unwrap();

        // Check bounding box
        let boxes = input.get("bounding_boxes").unwrap().as_array().unwrap();
        assert_eq!(boxes.len(), 1);

        // Check metadata
        let metadata = input.get("metadata").unwrap().as_object().unwrap();
        let io_type_key = "io.type";
        assert_eq!(metadata.get(io_type_key).unwrap().as_str().unwrap(), "i");
    }

    #[test]
    fn test_compile_insign_complex_metadata() {
        // Test: Complex JSON metadata values
        let signs = vec![SignInput {
            pos: [0, 0, 0],
            text: r#"@bot=rc([0,0,0],[10,5,10])
#bot:name="AI Bot v1"
#bot:version=2
#bot:active=true
#bot:config={"speed":100,"power":"high"}"#
                .to_string(),
        }];

        let result = compile_insign(signs);
        assert!(result.is_ok());

        let json = result.unwrap();
        let regions = json.as_object().unwrap();
        let bot = regions.get("bot").unwrap();
        let metadata = bot.get("metadata").unwrap().as_object().unwrap();

        // Check different value types
        let expected_name = "AI Bot v1";
        assert_eq!(
            metadata.get("name").unwrap().as_str().unwrap(),
            expected_name
        );
        assert_eq!(metadata.get("version").unwrap().as_i64().unwrap(), 2);
        assert!(metadata.get("active").unwrap().as_bool().unwrap());

        let config = metadata.get("config").unwrap().as_object().unwrap();
        assert_eq!(config.get("speed").unwrap().as_i64().unwrap(), 100);
        assert_eq!(config.get("power").unwrap().as_str().unwrap(), "high");
    }

    // ====================================================================================
    // ERROR HANDLING TESTS
    // ====================================================================================

    #[test]
    fn test_compile_insign_invalid_syntax() {
        // Test: Invalid Insign syntax should return error
        let invalid_text = "@invalid syntax here";
        let signs = vec![SignInput {
            pos: [0, 0, 0],
            text: invalid_text.to_string(),
        }];

        let result = compile_insign(signs);
        let error_msg = "Should fail on invalid syntax";
        assert!(result.is_err(), "{}", error_msg);
    }

    #[test]
    fn test_compile_insign_metadata_without_region() {
        // Test: Metadata without preceding geometry should error
        let orphan_meta = "#orphan.metadata=\"value\"";
        let signs = vec![SignInput {
            pos: [0, 0, 0],
            text: orphan_meta.to_string(),
        }];

        let result = compile_insign(signs);
        let should_fail_msg = "Should fail when metadata has no current region";
        assert!(result.is_err(), "{}", should_fail_msg);

        let error_msg = format!("{}", result.unwrap_err());
        let expected_error = "No current region";
        assert!(
            error_msg.contains(expected_error),
            "Error should mention missing current region"
        );
    }

    #[test]
    fn test_compile_insign_mixed_region_mode() {
        // Test: Region can't be both accumulator and defined
        let signs = vec![
            SignInput {
                pos: [0, 0, 0],
                text: "@cpu=rc([0,0,0],[1,1,1])".to_string(), // Accumulator
            },
            SignInput {
                pos: [0, 0, 0],
                text: "@cpu=a+b".to_string(), // Defined - conflict!
            },
        ];

        let result = compile_insign(signs);
        assert!(result.is_err(), "Should fail on mixed region mode");

        let error_msg = format!("{}", result.unwrap_err());
        assert!(error_msg.contains("cannot be both accumulator and defined"));
    }

    #[test]
    fn test_compile_insign_unknown_region_reference() {
        // Test: Expression referencing non-existent region
        let signs = vec![SignInput {
            pos: [0, 0, 0],
            text: "@result=nonexistent+alsomissing".to_string(),
        }];

        let result = compile_insign(signs);
        assert!(result.is_err(), "Should fail on unknown region reference");

        let error_msg = format!("{}", result.unwrap_err());
        assert!(error_msg.contains("Unknown region") || error_msg.contains("nonexistent"));
    }

    // ====================================================================================
    // BOOK EXTRACTION TESTS
    // ====================================================================================

    fn chest_with(pos: (i32, i32, i32), items: Vec<NbtValue>) -> UniversalSchematic {
        let mut schematic = UniversalSchematic::new("Books".to_string());
        schematic.set_block(pos.0, pos.1, pos.2, &BlockState::new("minecraft:chest"));
        let mut chest = BlockEntity::new("minecraft:chest".to_string(), pos);
        chest
            .nbt_mut()
            .insert("Items".to_string(), NbtValue::List(items));
        schematic.default_region.block_entities.insert(pos, chest);
        schematic
    }

    #[test]
    fn component_book_pages_join_into_one_program() {
        let book = compound([
            ("Slot", NbtValue::Byte(3)),
            ("id", string("minecraft:written_book")),
            (
                "components",
                compound([(
                    "minecraft:written_book_content",
                    compound([(
                        "pages",
                        NbtValue::List(vec![
                            // 1.20.5-1.21.4 JSON string, 1.21.5+ NBT literal
                            // and compound, and the unwrapped (non-filterable) form.
                            compound([("raw", string(r##"{"text":"#$global:a=1"}"##))]),
                            compound([("raw", string("#$global:b=2"))]),
                            compound([(
                                "raw",
                                compound([
                                    ("text", string("#$global:")),
                                    (
                                        "extra",
                                        NbtValue::List(vec![compound([("text", string("c=3"))])]),
                                    ),
                                ]),
                            )]),
                            string(r##"["#$global:",{"text":"d=4"}]"##),
                        ]),
                    )]),
                )]),
            ),
        ]);
        let texts = extract_insign(&chest_with((4, 5, 6), vec![book]));
        assert_eq!(texts.len(), 1);
        assert_eq!(texts[0].pos, [4, 5, 6]);
        assert_eq!(
            texts[0].carrier,
            InsignCarrier::Book {
                slot: Some(3),
                title: None
            }
        );
        assert_eq!(
            texts[0].text,
            "#$global:a=1\n#$global:b=2\n#$global:c=3\n#$global:d=4"
        );
    }

    #[test]
    fn legacy_tag_books_and_writable_books_are_read() {
        let written = compound([
            ("id", string("minecraft:written_book")),
            (
                "tag",
                compound([(
                    "pages",
                    NbtValue::List(vec![string(r##"{"text":"#$global:a=1"}"##)]),
                )]),
            ),
        ]);
        // Writable pages are literal, even when they look like JSON.
        let writable = compound([
            ("Slot", NbtValue::Byte(1)),
            ("id", string("minecraft:writable_book")),
            (
                "tag",
                compound([(
                    "pages",
                    NbtValue::List(vec![string("#$global:b={\"x\":1}")]),
                )]),
            ),
        ]);
        let json =
            compile_schematic_insign(&chest_with((0, 0, 0), vec![written, writable])).unwrap();
        assert_eq!(json["$global"]["metadata"]["a"], 1);
        assert_eq!(json["$global"]["metadata"]["b"]["x"], 1);
    }

    #[test]
    fn prose_books_are_not_insign() {
        let lore = insign_book("Diary", "Dear diary, @home we built #1 of many adders.");
        assert!(extract_insign(&chest_with((0, 0, 0), vec![lore])).is_empty());
    }

    #[test]
    fn authored_carriers_survive_a_schem_round_trip() {
        let program: String = (0..60)
            .map(|i| format!("#$global:test.v{i}={{\"in\":{{\"a\":{i}}}}}\n"))
            .collect();
        assert!(paginate(&program).len() > 1, "must span pages");
        let mut schematic = UniversalSchematic::new("Carriers".to_string());
        schematic.metadata.mc_version = Some(4189);
        place_insign_chest(
            &mut schematic,
            [0, 0, 0],
            "north",
            &[("tests", &program), ("doc", "; nothing\n#$global:doc=1")],
        )
        .unwrap();
        place_insign_lectern(&mut schematic, [2, 0, 0], "north", "bench", "#$global:l=1").unwrap();
        place_insign_sign(&mut schematic, [4, 0, 0], 0, "@io.a=rc([0,0,0],\n[1,0,0])").unwrap();

        let back = UniversalSchematic::from_schematic(&schematic.to_schematic().unwrap()).unwrap();
        let texts = extract_insign(&back);
        let got: Vec<&str> = texts.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(
            got,
            [
                program.trim_end(),
                "; nothing\n#$global:doc=1",
                "#$global:l=1",
                "@io.a=rc([0,0,0],\n[1,0,0])",
            ]
        );
    }

    #[test]
    fn strip_removes_carriers_but_keeps_machine_containers() {
        let mut schematic = chest_with(
            (0, 0, 0),
            vec![
                insign_book("t", "#$global:a=1"),
                compound([
                    ("Slot", NbtValue::Byte(1)),
                    ("id", string("minecraft:redstone")),
                    ("count", NbtValue::Int(64)),
                ]),
            ],
        );
        place_insign_lectern(&mut schematic, [2, 0, 0], "north", "b", "#$global:b=1").unwrap();
        strip_insign(&mut schematic);
        assert_eq!(
            schematic.get_block(0, 0, 0).unwrap().name,
            "minecraft:chest"
        );
        assert_eq!(schematic.get_block(2, 0, 0).unwrap().name, "minecraft:air");
        assert_eq!(schematic.get_block_entities_as_list().len(), 1);
    }

    /// Regression for Schem-at/Nucleation#80: sign lines stored as JSON objects,
    /// JSON string literals, bare NBT strings, or native NBT compounds all extract.
    #[test]
    fn extract_signs_handles_json_string_and_native_nbt_lines() {
        let forms = [
            NbtValue::String(r#"{"text":"hello"}"#.to_string()),
            NbtValue::String(r#""hello""#.to_string()),
            NbtValue::String("hello".to_string()),
            compound([("text", string("hello"))]),
        ];
        for msg in forms {
            let mut schematic = UniversalSchematic::new("sign80".to_string());
            schematic
                .set_block_from_string(0, 0, 0, "minecraft:oak_sign[rotation=0]")
                .unwrap();
            let mut sign = BlockEntity::new("minecraft:sign".to_string(), (0, 0, 0));
            sign.nbt_mut().insert(
                "front_text".to_string(),
                compound([(
                    "messages",
                    NbtValue::List(vec![msg.clone(), msg.clone(), msg.clone(), msg]),
                )]),
            );
            schematic.set_block_entity(crate::block_position::BlockPosition { x: 0, y: 0, z: 0 }, sign);
            let extracted = extract_signs(&schematic);
            assert_eq!(extracted.len(), 1);
            assert_eq!(extracted[0].text, "hello\nhello\nhello\nhello");
        }
    }

    /// Regression for Schem-at/Nucleation#81: unrelated signs with `@` (like `"by @bob"`
    /// or `"@bob"`) are skipped by `compile_schematic_insign` rather than rejecting
    /// the whole schematic or losing valid annotations on other signs.
    #[test]
    fn compile_schematic_insign_skips_unrelated_at_signs() {
        let mut schematic = UniversalSchematic::new("sign81".to_string());
        place_insign_sign(&mut schematic, [0, 0, 0], 0, "by @bob").unwrap();
        place_insign_sign(&mut schematic, [1, 0, 0], 0, "@alice\nmade this").unwrap();
        place_insign_sign(
            &mut schematic,
            [2, 0, 0],
            0,
            "@io.in=rc([0,0,0],[1,1,1])\n#io.in:label=\"ok\"",
        )
        .unwrap();

        let compiled = compile_schematic_insign(&schematic)
            .expect("decorative @ signs must not break schematic compilation");
        assert!(
            compiled.to_string().contains("io.in"),
            "valid annotation should survive: {compiled}"
        );
    }
}
