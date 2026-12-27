//! Reads the published layouts of `research/slimestone-cruiser`. This is only as
//! much of the slime IR as they use; `mc_lab::slimestone::ir` documents and
//! parses the whole format.

/// The cells of a slime IR text in its front view, as `Draft` words.
pub(super) fn cells(text: &str) -> Vec<([i32; 3], String)> {
    let mut lines = text.lines();
    let header = lines.next().expect("a header");
    let mut words = header.split([' ', '@', 'x', ',']).filter(|w| !w.is_empty());
    assert_eq!(
        (words.next(), words.next()),
        (Some("slime/1"), Some("front"))
    );
    let numbers: Vec<i32> = words.map(|w| w.parse().expect("a number")).collect();
    let [left, bottom, _, _, height, _] = numbers[..] else {
        panic!("{header:?} is not a corner and a size");
    };
    let mut legend = std::collections::BTreeMap::new();
    let (mut y, mut z) = (0, 0);
    let mut out = Vec::new();
    for line in lines {
        if let Some((token, state)) = line.split_once(" = ") {
            legend.insert(token, state);
        } else if let Some(layer) = line.strip_prefix("z=") {
            z = layer.parse().expect("one layer at a time");
            y = bottom + height;
        } else {
            y -= 1;
            let row = line.split_whitespace().zip(left..);
            out.extend(row.filter(|(token, _)| *token != ".").map(|(token, x)| {
                let word = legend.get(token).map(|state| state.to_string());
                ([x, y, z], word.unwrap_or_else(|| shorthand(token)))
            }));
        }
    }
    out
}

/// A token the format spells without a legend. The arrow is the block's facing.
fn shorthand(token: &str) -> String {
    let block = match token {
        "S" => "slime_block",
        "H" => "honey_block",
        "L" => "redstone_lamp[lit=false]",
        "L*" => "redstone_lamp[lit=true]",
        "R" => "redstone_block",
        "#" => "obsidian",
        _ => {
            let (arrow, kind) = token.split_at(1);
            let facing = match arrow {
                "<" => "west",
                ">" => "east",
                "^" => "up",
                "v" => "down",
                "n" => "north",
                "s" => "south",
                _ => panic!("{token:?} faces nowhere"),
            };
            let kind = match kind {
                "S" => "sticky_piston",
                "P" => "piston",
                "O" => "observer",
                _ => panic!("no layout here uses {token:?}"),
            };
            return format!("{kind}[facing={facing}]");
        }
    };
    block.to_string()
}
