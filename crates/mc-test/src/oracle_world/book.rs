//! Books as test carriers: every way a chest has ever stored pages, read back
//! to plain text, and the one way the generator writes them.
//!
//! | version | where | a page is |
//! |---|---|---|
//! | ≤ 1.20.4 | `tag.pages` | a JSON text component in a string |
//! | 1.20.5 – 1.21.4 | `components.minecraft:written_book_content.pages[].raw` | the same |
//! | ≥ 1.21.5 | same path | the component itself: a string, or a compound |
//!
//! Writable books hold bare strings throughout. The reader does not look at
//! the version: a page is JSON if it parses as a component, and an Insign page
//! starts with `;`, `@` or `#`, which never does.

use quartz_nbt::{NbtCompound, NbtList, NbtTag};

use super::anvil::{compound, compounds, int, list};

/// Lines on a book page, and the characters that reliably fit on one.
const PAGE_LINES: usize = 14;
const LINE_CHARS: usize = 19;
/// Vanilla syncs at most 100 pages of a written book.
const MAX_PAGES: usize = 100;

/// The text of every book a block entity holds, in slot order, one string per
/// book. Covers containers (`Items`) and lecterns (`Book`).
pub fn books_in(block_entity: &NbtCompound) -> Vec<String> {
    let mut items = compounds(block_entity, "Items");
    items.sort_by_key(|item| int(item, "Slot").unwrap_or(0) & 0xff);
    items.extend(compound(block_entity, &["Book"]).cloned());
    items.iter().filter_map(book_text).collect()
}

/// One item's pages joined by newlines; `None` when it is not a book.
pub fn book_text(item: &NbtCompound) -> Option<String> {
    let modern = compound(item, &["components"]).and_then(|components| {
        compound(
            components,
            &[
                "minecraft:written_book_content",
                "minecraft:writable_book_content",
            ],
        )
    });
    let content = modern.or_else(|| compound(item, &["tag"]))?;
    let Some(NbtTag::List(pages)) = content.inner().get("pages") else {
        return None;
    };
    let pages: Vec<String> = pages
        .iter()
        .map(|page| match page {
            // 1.20.5+ pairs each page with its chat-filtered twin.
            NbtTag::Compound(c) => component_text(c.inner().get("raw").unwrap_or(page)),
            _ => component_text(page),
        })
        .collect();
    Some(pages.join("\n"))
}

/// Flatten a page's text component to what a reader sees.
fn component_text(tag: &NbtTag) -> String {
    match tag {
        NbtTag::String(text) => {
            let json = text.trim_start().starts_with(['{', '[', '"']);
            json.then(|| serde_json::from_str(text).ok())
                .flatten()
                .map_or_else(|| text.clone(), |value| json_text(&value))
        }
        _ => nbt_text(tag),
    }
}

/// Strings inside a structured component are literal, whatever they look like.
fn nbt_text(tag: &NbtTag) -> String {
    match tag {
        NbtTag::String(text) => text.clone(),
        NbtTag::List(parts) => parts.iter().map(nbt_text).collect(),
        // Lists of mixed components wrap their bare strings under an empty key.
        NbtTag::Compound(c) => ["text", "", "extra"]
            .iter()
            .filter_map(|key| c.inner().get(*key))
            .map(nbt_text)
            .collect(),
        _ => String::new(),
    }
}

fn json_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(parts) => parts.iter().map(json_text).collect(),
        serde_json::Value::Object(map) => ["text", "extra"]
            .iter()
            .filter_map(|key| map.get(*key))
            .map(json_text)
            .collect(),
        _ => String::new(),
    }
}

/// Split directives into pages that fit on screen, never breaking a line
/// across pages: every page is then a readable run of whole statements.
pub fn paginate(lines: &[String]) -> Result<Vec<String>, String> {
    let mut pages: Vec<String> = Vec::new();
    let mut used = PAGE_LINES;
    for line in lines {
        let height = line.chars().count().div_ceil(LINE_CHARS).max(1);
        if used + height > PAGE_LINES {
            pages.push(line.clone());
            used = height;
        } else {
            let page = pages.last_mut().expect("used < PAGE_LINES implies a page");
            page.push('\n');
            page.push_str(line);
            used += height;
        }
    }
    if pages.len() > MAX_PAGES {
        return Err(format!(
            "{} pages is over a book's {MAX_PAGES}",
            pages.len()
        ));
    }
    Ok(pages)
}

/// A chest item holding `pages`, in the 1.21.5+ component form.
pub(crate) fn written_book(slot: i8, title: &str, pages: &[String]) -> NbtCompound {
    let raw = |text: &str| {
        let mut nbt = NbtCompound::new();
        nbt.insert("raw", text);
        nbt
    };
    let mut content = NbtCompound::new();
    content.insert("title", raw(title));
    content.insert("author", "mc-tick oracle");
    content.insert("generation", 0i32);
    content.insert("resolved", 1i8);
    content.insert("pages", list(pages.iter().map(|page| raw(page))));
    let mut components = NbtCompound::new();
    components.insert("minecraft:written_book_content", content);
    let mut item = NbtCompound::new();
    item.insert("Slot", slot);
    item.insert("id", "minecraft:written_book");
    item.insert("count", 1i32);
    item.insert("components", components);
    item
}

/// A waxed standing sign's block entity, in the 1.21.5+ form.
pub(crate) fn sign(lines: &[String]) -> NbtCompound {
    let side = |lines: &[String]| {
        let mut messages = NbtList::new();
        for i in 0..4 {
            messages.push(lines.get(i).map_or("", String::as_str));
        }
        let mut side = NbtCompound::new();
        side.insert("messages", messages);
        side.insert("color", "black");
        side.insert("has_glowing_text", 0i8);
        side
    };
    let mut nbt = NbtCompound::new();
    nbt.insert("id", "minecraft:sign");
    nbt.insert("front_text", side(lines));
    nbt.insert("back_text", side(lines));
    nbt.insert("is_waxed", 1i8);
    nbt
}

#[cfg(test)]
mod tests {
    use super::*;
    use quartz_nbt::snbt::parse;

    const TEXT: &str = "@plot=rc([0,0,0],[1,1,1])\n#id=\"a\"";

    fn chest(item: &str) -> Vec<String> {
        books_in(&parse(&format!("{{Items:[{item}]}}")).expect("the fixture parses"))
    }

    #[test]
    fn every_era_of_book_reads_the_same() {
        let json = r#"{\"text\":\"@plot=rc([0,0,0],[1,1,1])\",\"extra\":[\"\\n#id=\\\"a\\\"\"]}"#;
        let eras = [
            // 1.20.4 and older: JSON components in `tag.pages`.
            format!(r#"{{Slot:0b,id:"minecraft:written_book",Count:1b,tag:{{pages:["{json}"]}}}}"#),
            // 1.20.5 to 1.21.4: the same JSON, under a component.
            format!(
                r#"{{Slot:0b,id:"minecraft:written_book",count:1,components:{{"minecraft:written_book_content":{{pages:[{{raw:"{json}"}}]}}}}}}"#
            ),
            // 1.21.5 on: a literal string...
            r##"{Slot:0b,id:"minecraft:written_book",count:1,components:{"minecraft:written_book_content":{pages:[{raw:"@plot=rc([0,0,0],[1,1,1])"},{raw:"#id=\"a\""}]}}}"##.into(),
            // ...or a structured component.
            r##"{Slot:0b,id:"minecraft:written_book",count:1,components:{"minecraft:written_book_content":{pages:[{raw:{text:"@plot=rc([0,0,0],[1,1,1])"}},{raw:{text:"",extra:["#id=","\"a\""]}}]}}}"##.into(),
            // Book and quill, both eras: bare strings.
            r##"{Slot:0b,id:"minecraft:writable_book",Count:1b,tag:{pages:["@plot=rc([0,0,0],[1,1,1])","#id=\"a\""]}}"##.into(),
            r##"{Slot:0b,id:"minecraft:writable_book",count:1,components:{"minecraft:writable_book_content":{pages:[{raw:"@plot=rc([0,0,0],[1,1,1])"},{raw:"#id=\"a\""}]}}}"##.into(),
        ];
        for (era, item) in eras.iter().enumerate() {
            assert_eq!(chest(item), [TEXT], "era {era}");
        }
    }

    #[test]
    fn books_come_out_in_slot_order_and_other_items_are_ignored() {
        let texts = chest(
            r##"{Slot:9b,id:"minecraft:writable_book",tag:{pages:["#b=2"]}},{Slot:1b,id:"minecraft:stone",count:3},{Slot:4b,id:"minecraft:writable_book",tag:{pages:["#a=1"]}}"##,
        );
        assert_eq!(texts, ["#a=1", "#b=2"]);
    }

    #[test]
    fn a_lectern_carries_a_spec_too() {
        let nbt = parse(r##"{Book:{id:"minecraft:writable_book",tag:{pages:["#a=1"]}}}"##)
            .expect("parses");
        assert_eq!(books_in(&nbt), ["#a=1"]);
    }

    #[test]
    fn pages_hold_whole_lines_and_round_trip() {
        let lines: Vec<String> = (0..60)
            .map(|i| format!("#k{i}=\"{}\"", "x".repeat(i)))
            .collect();
        let pages = paginate(&lines).expect("fits");
        assert!(pages.len() > 1);
        let book = written_book(0, "t", &pages);
        assert_eq!(book_text(&book).expect("a book"), lines.join("\n"));
    }
}
