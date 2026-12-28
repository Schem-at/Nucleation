//! `nucleation init <name> [--template T] [--force]`: a small working build
//! with tests, to run at once and then edit.
//!
//! Three templates: a lever and a lamp, a flying machine, and a circuit with
//! typed ports. [`TEMPLATES`] lists them.
//!
//! The structure and its descriptor are written as text (`.snbt` and
//! `.test.json`), and once more as the single self-testing `.litematic` that
//! `nucleation port` makes from that pair.

use std::path::{Path, PathBuf};

use nucleation::formats::litematic::to_litematic;
use nucleation::formats::structure_snbt::to_structure_snbt;
use nucleation::tick::{Pos, TickSettleMode};
use nucleation::UniversalSchematic;

use crate::usage_and_exit;

struct Template {
    /// What `--template` calls it.
    name: &'static str,
    build: fn(&str) -> Result<UniversalSchematic, String>,
    tests: fn() -> String,
    /// The part of the README about this build. [`README`] follows it.
    readme: &'static str,
}

/// The first is the default. `cli_spec` lists the names again, for help and
/// completions; a test holds the two together.
const TEMPLATES: [Template; 3] = [
    Template {
        name: "redstone",
        build: lamp,
        tests: || LAMP_TESTS.to_string(),
        readme: LAMP_README,
    },
    Template {
        name: "slimestone",
        build: flyer,
        tests: || FLYER_TESTS.to_string(),
        readme: FLYER_README,
    },
    Template {
        name: "circuit",
        build: adder,
        tests: || adder_tests(&ADDER_VECTORS),
        readme: ADDER_README,
    },
];

// ------------------------------------------------------------------ redstone

/// A lever, two dust and a lamp in a row, on a stone floor.
const LAMP: &[(i32, i32, &str)] = &[
    (0, 0, "minecraft:smooth_stone"),
    (1, 0, "minecraft:smooth_stone"),
    (2, 0, "minecraft:smooth_stone"),
    (3, 0, "minecraft:smooth_stone"),
    (
        0,
        1,
        "minecraft:lever[face=floor,facing=east,powered=false]",
    ),
    (
        1,
        1,
        "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]",
    ),
    (
        2,
        1,
        "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]",
    ),
    (3, 1, "minecraft:redstone_lamp[lit=false]"),
];

fn lamp(name: &str) -> Result<UniversalSchematic, String> {
    let mut build = UniversalSchematic::new(name.to_string());
    for (x, y, block) in LAMP {
        place(&mut build, [*x, *y, 0], block)?;
    }
    Ok(build)
}

const LAMP_TESTS: &str = r#"{
  "format": 1,
  "cases": [
    {
      "name": "pulling the lever lights the lamp",
      "actions": [
        { "tick": 1, "use": [0, 1, 0] }
      ],
      "checks": [
        { "tick": 0, "expect": "blocks", "blocks": { "3,1,0": "minecraft:redstone_lamp[lit=false]" } },
        {
          "tick": 5,
          "expect": "blocks",
          "blocks": {
            "0,1,0": "minecraft:lever[powered=true]",
            "3,1,0": "minecraft:redstone_lamp[lit=true]"
          }
        }
      ]
    },
    {
      "name": "pulling it again puts everything back",
      "actions": [
        { "tick": 1, "use": [0, 1, 0] },
        { "tick": 10, "use": [0, 1, 0] }
      ],
      "checks": [
        { "tick": 8, "expect": "changed" },
        { "tick": 20, "expect": "initial" },
        { "tick": 20, "expect": "quiescent" }
      ]
    }
  ]
}
"#;

const LAMP_README: &str = "# {name}

A lever, two redstone dust and a lamp, with two tests: the lever lights the
lamp, and pulling it again puts everything back.
";

// ---------------------------------------------------------------- slimestone

/// Two flying machines seen from above, x to the right and z down. `S` is
/// slime, `H` honey, `>` and `<` sticky pistons, `(` and `)` observers looking
/// west and east, `#` obsidian.
const FLYER: [&str; 6] = [
    "............#",
    "#SS<).......#",
    ".(>SS.......#",
    ".(>HH.......#",
    "#HH<).......#",
    "............#",
];

fn flyer(name: &str) -> Result<UniversalSchematic, String> {
    let mut build = UniversalSchematic::new(name.to_string());
    draw(&mut build, 0, &FLYER, |c| match c {
        'S' => "minecraft:slime_block",
        'H' => "minecraft:honey_block",
        '>' => "minecraft:sticky_piston[extended=false,facing=east]",
        '<' => "minecraft:sticky_piston[extended=false,facing=west]",
        '(' => "minecraft:observer[facing=west,powered=false]",
        ')' => "minecraft:observer[facing=east,powered=false]",
        _ => "minecraft:obsidian",
    })?;
    Ok(build)
}

const FLYER_TESTS: &str = r#"{
  "format": 1,
  "cases": [
    {
      "name": "it stays docked until something calls it",
      "settle": "in-world",
      "checks": [
        { "tick": 40, "expect": "changes", "count": 0 }
      ]
    },
    {
      "name": "it flies to the far wall and comes home",
      "settle": "in-world",
      "actions": [
        { "tick": 4, "place": [0, 0, 2], "state": "minecraft:stone" },
        { "tick": 4, "place": [0, 0, 3], "state": "minecraft:stone" },
        { "tick": 5, "place": [0, 0, 2], "state": "minecraft:air" },
        { "tick": 5, "place": [0, 0, 3], "state": "minecraft:air" },
        { "tick": 94, "place": [12, 0, 1], "state": "minecraft:gold_block" },
        { "tick": 94, "place": [12, 0, 4], "state": "minecraft:gold_block" }
      ],
      "checks": [
        {
          "tick": 92,
          "expect": "blocks",
          "blocks": {
            "11,0,1": "minecraft:observer[facing=east]",
            "11,0,2": "minecraft:slime_block",
            "11,0,3": "minecraft:honey_block",
            "11,0,4": "minecraft:observer[facing=east]"
          }
        },
        { "tick": 92, "expect": "air", "region": [[1, 0, 1], [7, 0, 4]] },
        { "tick": 190, "expect": "initial", "region": [[0, 0, 0], [11, 0, 5]] },
        { "tick": 190, "expect": "quiescent" }
      ]
    }
  ]
}
"#;

const FLYER_README: &str = "# {name}

Two flying machines side by side, one of slime and one of honey. Slime and
honey do not stick to each other, so the pair flies as one: seven blocks east
to the obsidian wall, and back.

An observer that sees a change starts them. The tests put a stone block in
front of the two at the back, then turn the two blocks of the wall that the
front two look at into gold.

Both tests say `\"settle\": \"in-world\"`: the build starts exactly as saved.
Without it the blocks count as just placed, which makes observers fire and the
machine leave before the test begins.
";

// ------------------------------------------------------------------- circuit

/// Blocks under the adder, seen from above: x to the right, z down.
const ADDER_FLOOR: [&str; 10] = [
    ".....c.........c....",
    ".....c.........c....",
    "..ccccc.....ccccc...",
    ".ccccccc...ccccccc..",
    "cc..cccccccc..cccccc",
    ".c..c......c..c.....",
    ".ccccc.....ccccc....",
    ".cccccc....cccccc...",
    "...cccc......cccc...",
    "...c..c......c..c.c.",
];

/// Two full adders, the carry of the right one feeding the left. `I` is a
/// lever, `O` a lamp, `d` dust, `c` concrete, `<` and `^` repeaters, `L` and
/// `U` subtracting comparators; signals go left and up.
const ADDER: [&str; 10] = [
    ".....O.........O....",
    ".....^.........^....",
    "..dc<dc.....dc<dc...",
    ".cL<dUUd...cL<dUUd..",
    "Od..dddd<ddd..dddd<d",
    ".c..^......c..^.....",
    ".Ud<dc.....Ud<dc....",
    ".c<dUUd....c<dUUd...",
    "...dddd......dddd...",
    "...I..I......I..I...",
];

/// The cells of each port, bit 0 first.
const PORT_A: [[i32; 3]; 2] = [[13, 1, 9], [3, 1, 9]];
const PORT_B: [[i32; 3]; 2] = [[16, 1, 9], [6, 1, 9]];
const PORT_SUM: [[i32; 3]; 3] = [[15, 1, 0], [5, 1, 0], [0, 1, 4]];

/// The free cell with the book that declares the ports.
const CHEST: [i32; 3] = [18, 1, 9];

/// The `a` and `b` of each scaffolded case.
const ADDER_VECTORS: [(u32, u32); 4] = [(1, 0), (1, 2), (3, 1), (3, 3)];

fn adder(name: &str) -> Result<UniversalSchematic, String> {
    let mut build = UniversalSchematic::new(name.to_string());
    draw(&mut build, 0, &ADDER_FLOOR, |_| "minecraft:gray_concrete")?;
    draw(&mut build, 1, &ADDER, |c| match c {
        'I' => "minecraft:lever[face=floor,facing=north,powered=false]",
        'O' => "minecraft:redstone_lamp[lit=false]",
        'd' => "minecraft:redstone_wire[east=side,north=side,power=0,south=side,west=side]",
        '<' => "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]",
        '^' => "minecraft:repeater[delay=1,facing=south,locked=false,powered=false]",
        'L' => "minecraft:comparator[facing=east,mode=subtract,powered=false]",
        'U' => "minecraft:comparator[facing=south,mode=subtract,powered=false]",
        _ => "minecraft:gray_concrete",
    })?;
    // The drawing says where dust is, not what it connects to.
    let sim =
        nucleation::tick::from_schematic(&build, TickSettleMode::Placement, Pos::new(0, 0, 0), &[])
            .map_err(|e| format!("settling the circuit: {e}"))?;
    for (at, state) in sim.world().iter_non_air() {
        let block = sim.registry().descriptor(state).unwrap_or_default();
        place(&mut build, [at.x, at.y, at.z], block)?;
    }
    nucleation::insign::place_insign_chest(&mut build, CHEST, "south", &[("Ports", &ports())])?;
    Ok(build)
}

/// The typed ports as Insign, relative to the chest so they move with it.
fn ports() -> String {
    let mut text = String::new();
    for (name, kind, cells) in [
        ("a", "input", &PORT_A[..]),
        ("b", "input", &PORT_B[..]),
        ("sum", "output", &PORT_SUM[..]),
    ] {
        for cell in cells {
            let [x, y, z]: [i32; 3] = std::array::from_fn(|i| cell[i] - CHEST[i]);
            text.push_str(&format!("@io.{name}=rc([{x},{y},{z}],[{x},{y},{z}])\n"));
        }
        text.push_str(&format!(
            "#io.{name}:type=\"{kind}\"\n\
             #io.{name}:data_type=\"unsigned:{}\"\n\
             #io.{name}:sort=\"preserve\"\n",
            cells.len()
        ));
    }
    text
}

/// One case per pair of inputs: pull the levers of the set bits, read the sum.
fn adder_tests(vectors: &[(u32, u32)]) -> String {
    let set = |value: u32, bit: usize| value >> bit & 1 == 1;
    let cases: Vec<String> = vectors
        .iter()
        .map(|(a, b)| {
            let sum = a + b;
            let actions: Vec<String> = [(*a, PORT_A), (*b, PORT_B)]
                .iter()
                .flat_map(|(value, cells)| {
                    let bits = cells.iter().enumerate();
                    bits.filter(|(bit, _)| set(*value, *bit))
                        .map(|(_, cell)| cell)
                })
                .map(|cell| format!("        {{ \"tick\": 1, \"use\": {cell:?} }}"))
                .collect();
            let lamps: Vec<String> = PORT_SUM
                .iter()
                .enumerate()
                .map(|(bit, [x, y, z])| {
                    let lit = set(sum, bit);
                    format!("            \"{x},{y},{z}\": \"minecraft:redstone_lamp[lit={lit}]\"")
                })
                .collect();
            format!(
                r#"    {{
      "name": "{a} + {b} = {sum}",
      "actions": [
{}
      ],
      "checks": [
        {{
          "tick": 40,
          "expect": "blocks",
          "blocks": {{
{}
          }}
        }},
        {{ "tick": 40, "expect": "quiescent" }}
      ]
    }}"#,
                actions.join(",\n"),
                lamps.join(",\n")
            )
        })
        .collect();
    format!(
        "{{\n  \"format\": 1,\n  \"cases\": [\n{}\n  ]\n}}\n",
        cases.join(",\n")
    )
}

const ADDER_README: &str = "# {name}

A 2-bit adder: levers set `a` and `b`, lamps show `sum`. Each test is one sum.

| Port | Type | Blocks, lowest bit first |
|---|---|---|
| `a` | input, `unsigned:2` | levers at `13,1,9` and `3,1,9` |
| `b` | input, `unsigned:2` | levers at `16,1,9` and `6,1,9` |
| `sum` | output, `unsigned:3` | lamps at `15,1,0`, `5,1,0` and `0,1,4` |

To add a sum, copy a case, `use` the levers of the bits that are 1, and list
which lamps light up.

The book in the chest declares the same ports, so code can use numbers and
leave the levers alone. In Python (`pip install nucleation`):

```python
from nucleation import ExecutionMode, Schematic, TypedCircuitExecutor

adder = TypedCircuitExecutor.from_insign(Schematic.open(\"{name}.litematic\"))
print(adder.execute('{\"a\": 3, \"b\": 2}', ExecutionMode.until_stable(20, 400)))
```

The 20 is how many ticks the lamps must hold still to count as done. Keep it
above the 10 ticks a carry takes to get through.
";

// -------------------------------------------------------------------- shared

/// Follows every template's own part.
const README: &str = "
## Run it

    nucleation test .
    nucleation test . --render \"../{name}-renders\"

| File | What it is |
|---|---|
| `{name}.snbt` | the build, as text |
| `{name}.test.json` | its tests |
| `{name}.litematic` | both in one file: opens in Litematica, and `nucleation test` runs it anywhere |

## Change something

1. Edit `{name}.test.json`. Break a check on purpose to see what a failure looks
   like.
2. Run `nucleation test .`
3. Run `nucleation port . --out .` to rebuild `{name}.litematic` from the other two.

To test a build of your own, convert it over this one and update the positions
in the tests:

    nucleation convert my-build.litematic -o {name}.snbt --to structure_snbt

## Writing tests

Positions are `x,y,z` from the build's lowest corner. A game tick is 1/20 s.

- `actions` happen during a tick: `use` right-clicks a block, `place` with
  `state` sets one, `drop` throws an item in.
- `checks` look at the world after that many ticks. `blocks` compares blocks
  (properties you leave out can be anything), `changed` and `initial` compare
  with the start, `quiescent` means nothing is still moving.

`--render DIR` draws a GIF of every test. `nucleation help test` lists the other
options.
";

/// Draw one layer: rows run along z, characters along x, and `.` is air.
fn draw(
    build: &mut UniversalSchematic,
    y: i32,
    rows: &[&str],
    block: impl Fn(char) -> &'static str,
) -> Result<(), String> {
    for (z, row) in (0..).zip(rows) {
        for (x, c) in (0..).zip(row.chars()).filter(|(_, c)| *c != '.') {
            place(build, [x, y, z], block(c))?;
        }
    }
    Ok(())
}

fn place(build: &mut UniversalSchematic, [x, y, z]: [i32; 3], block: &str) -> Result<(), String> {
    build
        .set_block_from_string(x, y, z, block)
        .map(|_| ())
        .map_err(|e| format!("placing {block}: {e}"))
}

pub(crate) fn init_main(args: impl Iterator<Item = String>) {
    let mut target: Option<PathBuf> = None;
    let mut force = false;
    let mut template = &TEMPLATES[0];
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--force" => force = true,
            "--template" => {
                let wanted = args.next().unwrap_or_else(|| usage_and_exit());
                template = TEMPLATES
                    .iter()
                    .find(|t| t.name.eq_ignore_ascii_case(&wanted))
                    .unwrap_or_else(|| usage_and_exit());
            }
            other if other.starts_with('-') => usage_and_exit(),
            other => {
                if target.replace(PathBuf::from(other)).is_some() {
                    eprintln!("nucleation init: give one name (quote it if it has spaces)");
                    std::process::exit(2);
                }
            }
        }
    }
    let Some(target) = target else {
        usage_and_exit()
    };
    match scaffold(&target, template, force) {
        Ok(name) => {
            let dir = target.display();
            // Beside the build: `test` would try to read a GIF inside it.
            let renders = target.with_file_name(format!("{name}-renders"));
            println!(
                "created {dir}\n\
                 \x20 {name}.snbt       the build, as text\n\
                 \x20 {name}.test.json  its tests\n\
                 \x20 {name}.litematic  both in one file, ready to share\n\
                 \x20 README.md{:pad$}  how to change them\n\
                 \n\
                 next:\n\
                 \x20 nucleation test {test}\n\
                 \x20 nucleation test {test} --render {}",
                "",
                quoted(&renders.display().to_string()),
                test = quoted(&dir.to_string()),
                pad = (name.chars().count() + ".test.json".len()).saturating_sub("README.md".len()),
            );
        }
        Err(why) => {
            eprintln!("nucleation init: {why}");
            std::process::exit(2);
        }
    }
}

/// Write the files into `target`, named after its last component. Returns
/// that name. Nothing is written when any of the files is already there,
/// unless `force`.
fn scaffold(target: &Path, template: &Template, force: bool) -> Result<String, String> {
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("`{}` does not end in a name", target.display()))?;
    // A dot would confuse the `<stem>.test.json` pairing.
    let valid = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | ' ');
    if !name.chars().all(valid) {
        let cleaned: String = name
            .chars()
            .map(|c| if valid(c) { c } else { '-' })
            .collect();
        return Err(format!(
            "`{name}` cannot name a build: use letters, digits, `-` and `_`, such as `{cleaned}`"
        ));
    }

    let mut build = (template.build)(name)?;
    let tests = (template.tests)();
    let snbt = to_structure_snbt(&build).map_err(|e| format!("writing the structure: {e:?}"))?;
    build.metadata.embedded_test = Some(tests.trim().to_string());
    let litematic = to_litematic(&build).map_err(|e| format!("writing the litematic: {e:?}"))?;

    let files = [
        (format!("{name}.snbt"), snbt),
        (format!("{name}.test.json"), tests.into_bytes()),
        (format!("{name}.litematic"), litematic),
        (
            "README.md".to_string(),
            format!("{}{README}", template.readme)
                .replace("{name}", name)
                .into_bytes(),
        ),
    ];
    if !force {
        let taken: Vec<&str> = files
            .iter()
            .map(|(file, _)| file.as_str())
            .filter(|file| target.join(file).exists())
            .collect();
        if !taken.is_empty() {
            return Err(format!(
                "{} already has {}; pick another name, or pass --force to overwrite",
                target.display(),
                taken.join(", ")
            ));
        }
    }
    std::fs::create_dir_all(target).map_err(|e| format!("creating {}: {e}", target.display()))?;
    for (file, bytes) in files {
        let path = target.join(file);
        std::fs::write(&path, bytes).map_err(|e| format!("writing {}: {e}", path.display()))?;
    }
    Ok(name.to_string())
}

fn quoted(path: &str) -> String {
    if path.contains(' ') {
        format!("'{path}'")
    } else {
        path.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::test::{discover, run_file_caught, FileOutcome, Options};

    fn scratch(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("nucleation-init-{label}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn options() -> Options {
        Options {
            filter: String::new(),
            specs: None,
            json: false,
            trace_window: 2,
            data_version: None,
            paths: Vec::new(),
            render: None,
        }
    }

    fn redstone() -> &'static Template {
        &TEMPLATES[0]
    }

    /// Both carriers of every template pass every case as scaffolded.
    #[test]
    fn a_fresh_scaffold_passes_its_own_tests() {
        let root = scratch("fresh");
        for template in &TEMPLATES {
            let target = root.join("nested").join(format!("my-{}", template.name));
            let name = scaffold(&target, template, false).unwrap();
            assert_eq!(name, format!("my-{}", template.name));
            let wanted = mc_test::parse_suite(&(template.tests)(), &name)
                .unwrap()
                .len();
            assert!(wanted >= 2, "{name}");

            let files = discover(std::slice::from_ref(&target), "");
            assert_eq!(files.len(), 2, "the structure and the litematic: {files:?}");
            for (base, file) in files {
                let cases = match run_file_caught(&base, &file, &options()) {
                    FileOutcome::Ran(cases) => cases,
                    FileOutcome::Unported => panic!("{} has no tests", file.display()),
                    FileOutcome::Broken(why) => panic!("{}: {why}", file.display()),
                };
                assert_eq!(cases.len(), wanted);
                for case in cases {
                    assert_eq!(case.outcome, Ok(()), "{}: {}", file.display(), case.name);
                }
            }
            let readme = std::fs::read_to_string(target.join("README.md")).unwrap();
            assert!(!readme.contains("{name}"), "{readme}");
        }
        std::fs::remove_dir_all(&root).ok();
    }

    /// Not only the sums we ship: whichever one a reader adds next works too.
    #[test]
    fn the_adder_adds_every_pair() {
        let root = scratch("adder");
        let target = root.join("adder");
        scaffold(&target, &TEMPLATES[2], false).unwrap();
        let every: Vec<(u32, u32)> = (0..16).map(|n| (n >> 2, n & 3)).collect();
        std::fs::write(target.join("adder.test.json"), adder_tests(&every)).unwrap();
        let snbt = target.join("adder.snbt");
        let FileOutcome::Ran(cases) = run_file_caught(&target, &snbt, &options()) else {
            panic!("did not run");
        };
        assert_eq!(cases.len(), 16);
        for case in cases {
            assert_eq!(case.outcome, Ok(()), "{}", case.name);
        }
        std::fs::remove_dir_all(&root).ok();
    }

    /// The book, once saved and loaded, names the cells the tests press.
    #[test]
    fn the_adder_declares_the_ports_its_tests_use() {
        let build = adder("adder").unwrap();
        let bytes = to_litematic(&build).unwrap();
        let read = nucleation::formats::litematic::from_litematic(&bytes).unwrap();
        let ports = nucleation::insign::compile_schematic_insign(&read).unwrap();
        for (name, block, cells) in [
            ("a", "minecraft:lever", &PORT_A[..]),
            ("b", "minecraft:lever", &PORT_B[..]),
            ("sum", "minecraft:redstone_lamp", &PORT_SUM[..]),
        ] {
            let boxes: Vec<_> = cells.iter().map(|c| [c, c]).collect();
            let port = &ports[format!("io.{name}")];
            assert_eq!(port["bounding_boxes"], serde_json::json!(boxes), "{ports}");
            for [x, y, z] in cells {
                let found = read.get_block(*x, *y, *z).unwrap();
                assert_eq!(found.name, block, "{name} at {x},{y},{z}");
                assert!(ADDER_README.contains(&format!("`{x},{y},{z}`")));
            }
        }
    }

    #[test]
    fn the_option_table_lists_the_templates() {
        use crate::commands::cli_spec::{find, Kind};
        let option = find("init").unwrap().option("--template").unwrap();
        let names: Vec<&str> = TEMPLATES.iter().map(|t| t.name).collect();
        assert_eq!(option.value.unwrap().1, Kind::OneOf(names.leak()));
    }

    /// The tests test something: a build whose lamp is missing fails them.
    #[test]
    fn a_broken_build_fails_the_scaffolded_tests() {
        let root = scratch("broken");
        let target = root.join("lamp");
        scaffold(&target, redstone(), false).unwrap();
        let snbt = target.join("lamp.snbt");
        let text = std::fs::read_to_string(&snbt).unwrap();
        let gutted = text.replace("minecraft:redstone_lamp{lit:false}", "minecraft:stone");
        assert_ne!(text, gutted);
        std::fs::write(&snbt, gutted).unwrap();
        let FileOutcome::Ran(cases) = run_file_caught(&target, &snbt, &options()) else {
            panic!("did not run");
        };
        assert!(cases[0].outcome.is_err());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn existing_files_survive_unless_forced() {
        let root = scratch("existing");
        let target = root.join("lamp");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("README.md"), "mine").unwrap();
        let why = scaffold(&target, redstone(), false).unwrap_err();
        assert!(
            why.contains("README.md") && why.contains("--force"),
            "{why}"
        );
        assert_eq!(
            std::fs::read_to_string(target.join("README.md")).unwrap(),
            "mine"
        );
        assert!(!target.join("lamp.snbt").exists(), "nothing was written");
        scaffold(&target, redstone(), true).unwrap();
        assert!(target.join("lamp.snbt").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_name_that_would_break_the_pairing_is_refused_with_a_better_one() {
        let why = scaffold(Path::new("door.v2"), redstone(), false).unwrap_err();
        assert!(why.contains("`door-v2`"), "{why}");
        assert!(scaffold(Path::new(".."), redstone(), false).is_err());
    }
}
