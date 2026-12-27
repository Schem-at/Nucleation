//! `nucleation init <name> [--force]`: a small working build with tests, to
//! run at once and then edit.
//!
//! The structure and its descriptor are written as text (`.snbt` and
//! `.test.json`), and once more as the single self-testing `.litematic` that
//! `nucleation port` makes from that pair.

use std::path::{Path, PathBuf};

use nucleation::formats::litematic::to_litematic;
use nucleation::formats::structure_snbt::to_structure_snbt;
use nucleation::UniversalSchematic;

use crate::usage_and_exit;

/// A lever, two dust and a lamp in a row, on a stone floor.
const BLOCKS: &[(i32, i32, &str)] = &[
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

const TESTS: &str = r#"{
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

const README: &str = "# {name}

A lever, two redstone dust and a lamp, with two tests.

    nucleation test .

| File | What it is |
|---|---|
| `{name}.snbt` | the build, as text |
| `{name}.test.json` | its tests |
| `{name}.litematic` | both in one file: opens in Litematica, and `nucleation test` runs it anywhere |

## Change something

1. Edit `{name}.test.json`. Break a test on purpose (`lit=true` to `lit=false`) to
   see what a failure looks like.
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

`nucleation help test` lists the options, including `--render DIR` for a GIF of
every test.
";

pub(crate) fn init_main(args: impl Iterator<Item = String>) {
    let mut target: Option<PathBuf> = None;
    let mut force = false;
    for arg in args {
        match arg.as_str() {
            "--force" => force = true,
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
    match scaffold(&target, force) {
        Ok(name) => {
            let dir = target.display();
            println!(
                "created {dir}\n\
                 \x20 {name}.snbt       the build, as text\n\
                 \x20 {name}.test.json  its tests\n\
                 \x20 {name}.litematic  both in one file, ready to share\n\
                 \x20 README.md{:pad$}  how to change them\n\
                 \n\
                 next:\n\
                 \x20 nucleation test {}",
                "",
                quoted(&dir.to_string()),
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
fn scaffold(target: &Path, force: bool) -> Result<String, String> {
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

    let mut build = UniversalSchematic::new(name.to_string());
    for (x, y, block) in BLOCKS {
        build
            .set_block_from_string(*x, *y, 0, block)
            .map_err(|e| format!("placing {block}: {e}"))?;
    }
    let snbt = to_structure_snbt(&build).map_err(|e| format!("writing the structure: {e:?}"))?;
    build.metadata.embedded_test = Some(TESTS.trim().to_string());
    let litematic = to_litematic(&build).map_err(|e| format!("writing the litematic: {e:?}"))?;

    let files = [
        (format!("{name}.snbt"), snbt),
        (format!("{name}.test.json"), TESTS.as_bytes().to_vec()),
        (format!("{name}.litematic"), litematic),
        (
            "README.md".to_string(),
            README.replace("{name}", name).into_bytes(),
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
            paths: Vec::new(),
            render: None,
        }
    }

    /// Every carrier passes both cases as scaffolded.
    #[test]
    fn a_fresh_scaffold_passes_its_own_tests() {
        let root = scratch("fresh");
        let target = root.join("nested/my-lamp");
        assert_eq!(scaffold(&target, false).unwrap(), "my-lamp");

        let files = discover(std::slice::from_ref(&target), "");
        assert_eq!(files.len(), 2, "the structure and the litematic: {files:?}");
        for (base, file) in files {
            let FileOutcome::Ran(cases) = run_file_caught(&base, &file, &options()) else {
                panic!("{} did not run", file.display());
            };
            assert_eq!(cases.len(), 2);
            for case in cases {
                assert_eq!(case.outcome, Ok(()), "{}: {}", file.display(), case.name);
            }
        }
        std::fs::remove_dir_all(&root).ok();
    }

    /// The tests test something: a build whose lamp is missing fails them.
    #[test]
    fn a_broken_build_fails_the_scaffolded_tests() {
        let root = scratch("broken");
        let target = root.join("lamp");
        scaffold(&target, false).unwrap();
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
        let why = scaffold(&target, false).unwrap_err();
        assert!(
            why.contains("README.md") && why.contains("--force"),
            "{why}"
        );
        assert_eq!(
            std::fs::read_to_string(target.join("README.md")).unwrap(),
            "mine"
        );
        assert!(!target.join("lamp.snbt").exists(), "nothing was written");
        scaffold(&target, true).unwrap();
        assert!(target.join("lamp.snbt").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_name_that_would_break_the_pairing_is_refused_with_a_better_one() {
        let why = scaffold(Path::new("door.v2"), false).unwrap_err();
        assert!(why.contains("`door-v2`"), "{why}");
        assert!(scaffold(Path::new(".."), false).is_err());
    }
}
