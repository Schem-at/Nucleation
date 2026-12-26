//! The building, simulating and exporting commands, end to end.

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;

mod common;
use common::TempDir;

struct Ran {
    code: i32,
    out: Vec<u8>,
    err: String,
}

impl Ran {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.out).into_owned()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.out)
            .unwrap_or_else(|e| panic!("not one JSON document: {e}\n{}\n{}", self.text(), self.err))
    }

    /// Check the exit code, showing what the command said when it is another.
    fn exits(self, code: i32) -> Self {
        assert_eq!(self.code, code, "{}\n{}", self.text(), self.err);
        self
    }
}

impl TempDir {
    fn run(&self, args: &[&str]) -> Ran {
        self.pipe(args, b"")
    }

    fn pipe(&self, args: &[&str], stdin: &[u8]) -> Ran {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nucleation"))
            .args(args)
            .current_dir(self.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(stdin).unwrap();
        let out = child.wait_with_output().unwrap();
        Ran {
            code: out.status.code().expect("ended by a signal"),
            out: out.stdout,
            err: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    fn info(&self, file: &str) -> Value {
        self.run(&["info", file, "--json"]).exits(0).json()
    }

    /// Lever, repeater with the longest delay, lamp.
    fn slow_lamp(&self) -> &'static str {
        self.run(&[
            "scene",
            "--cuboid",
            "0,0,0:3,0,0",
            "--set",
            "0,1,0=minecraft:lever[face=floor,facing=east,powered=false]",
            "--set",
            "1,1,0=minecraft:redstone_wire[east=side,west=side,power=0]",
            "--set",
            "2,1,0=minecraft:repeater[facing=west,delay=4,powered=false,locked=false]",
            "--set",
            "3,1,0=minecraft:redstone_lamp[lit=false]",
            "-o",
            "lamp.litematic",
        ])
        .exits(0);
        "lamp.litematic"
    }
}

fn count(info: &Value, block: &str) -> u64 {
    let palette = info["palette"].as_array().unwrap();
    palette
        .iter()
        .filter(|entry| entry[0].as_str().unwrap().starts_with(block))
        .map(|entry| entry[1].as_u64().unwrap())
        .sum()
}

#[test]
fn sdf_builds_a_shape_and_keeps_to_its_bounds() {
    let dir = TempDir::new("sdf");
    let gold = "minecraft:gold_block";
    dir.run(&[
        "sdf",
        "--expr",
        "sphere(p, 4)",
        "--block",
        gold,
        "--name",
        "Orb",
        "-o",
        "orb.litematic",
    ])
    .exits(0);
    let whole = dir.info("orb.litematic");
    assert_eq!(whole["name"], "Orb");
    assert_eq!(whole["total_blocks"], 280);
    assert_eq!(count(&whole, gold), 280);

    std::fs::write(dir.path().join("orb.txt"), "sphere(p, 4)\n").unwrap();
    let args = [
        "sdf",
        "--expr-file",
        "orb.txt",
        "--bounds",
        "0,-9,-9,9,9,9",
        "--to",
        "litematic",
        "-o",
        "-",
    ];
    let half = dir.run(&args).exits(0);
    let read = dir
        .pipe(&["info", "-", "--json"], &half.out)
        .exits(0)
        .json();
    assert_eq!(read["total_blocks"], 140, "half of the sphere");

    let bad = dir
        .run(&["sdf", "--expr", "sphere(p", "-o", "bad.schem"])
        .exits(2);
    assert!(!bad.err.is_empty());
    assert!(!dir.path().join("bad.schem").exists());
}

#[test]
fn worldgen_writes_a_world_that_reads_back() {
    let dir = TempDir::new("worldgen");
    let flat = [
        "worldgen",
        "--expr",
        "y - 4",
        "--chunks",
        "-1,0,0,0",
        "--y-range",
        "0,16",
        "-o",
        "world",
    ];
    dir.run(&flat).exits(0);
    assert!(dir.path().join("world/level.dat").is_file());
    for region in ["world/region/r.-1.0.mca", "world/region/r.0.0.mca"] {
        let info = dir.info(region);
        assert_eq!(info["total_blocks"], 16 * 16 * 4, "{region}");
        assert_eq!(count(&info, "minecraft:grass_block"), 256, "{region}");
    }
    for preset in ["archipelago", "karst"] {
        dir.run(&[
            "worldgen", "--preset", preset, "--chunks", "0,0,0,0", "-o", preset,
        ])
        .exits(0);
        assert!(dir.info(&format!("{preset}/region/r.0.0.mca"))["total_blocks"].as_u64() > Some(0));
    }
    let bad = dir
        .run(&["worldgen", "--preset", "nope", "-o", "nope"])
        .exits(2);
    assert!(bad.err.contains("nope"), "{}", bad.err);
}

#[test]
fn fuzz_saves_a_failure_that_replay_reproduces() {
    let dir = TempDir::new("fuzz");
    let lamp = dir.slow_lamp();
    let good = dir
        .run(&["fuzz", lamp, "--seeds", "3", "--origins", "2x1x2", "--json"])
        .exits(0)
        .json();
    assert_eq!(
        (&good["total_runs"], &good["failed"]),
        (&12.into(), &0.into())
    );

    // One click leaves the lamp lit, so the build is not back where it began.
    let once = [
        "fuzz",
        lamp,
        "--seeds",
        "2",
        "--uses",
        "1",
        "--checks",
        "return_to_baseline",
        "--save-failure",
        "bad.json",
    ];
    let bad = dir.run(&once).exits(1);
    assert!(bad.text().contains("bad.json"), "{}", bad.text());
    let again = dir
        .run(&[
            "replay",
            "bad.json",
            "--checks",
            "return_to_baseline",
            "--json",
        ])
        .exits(1)
        .json();
    assert_eq!(again["passed"], false);
    assert_eq!(again["scenario"]["actions"].as_array().unwrap().len(), 1);
    dir.run(&["replay", "bad.json", "--checks", "no_refusal"])
        .exits(0);
}

#[test]
fn evolve_shortens_a_delay_and_its_output_pipes() {
    let dir = TempDir::new("evolve");
    let lamp = dir.slow_lamp();
    let args = [
        "evolve",
        lamp,
        "--generations",
        "6",
        "--population",
        "8",
        "--seed",
        "1",
        "--json",
        "-o",
    ];
    let report = dir
        .run(&[&args[..], &["fast.litematic"]].concat())
        .exits(0)
        .json();
    assert_eq!(report["gene_count"], 1);
    let fast = dir.info("fast.litematic");
    assert_eq!(count(&fast, "minecraft:repeater"), 1);
    assert_eq!(count(&fast, "minecraft:repeater[delay=4"), 0, "{fast}");

    // On a pipe the schematic is all there is; the report goes to stderr.
    let piped = dir
        .run(&[&args[..], &["-", "--to", "litematic"]].concat())
        .exits(0);
    let read = dir
        .pipe(&["info", "-", "--json"], &piped.out)
        .exits(0)
        .json();
    assert_eq!(read["palette"], fast["palette"]);
    assert_eq!(&piped.out[..2], [0x1f, 0x8b]);
    let report: Value = serde_json::from_str(&piped.err).unwrap();
    assert_eq!(report["gene_count"], 1);
}

const CASE: &str = r#"{"name":"holds","checks":[{"tick":1,"expect":"blocks","blocks":{"0,0,0":"minecraft:stone"}}]}"#;

#[test]
fn port_makes_a_litematic_that_tests_itself() {
    let dir = TempDir::new("port");
    for name in ["good", "bad"] {
        let to = format!("tests/deep/{name}.snbt");
        std::fs::create_dir_all(dir.path().join("tests/deep")).unwrap();
        dir.run(&["scene", "--set", "0,0,0=minecraft:stone", "-o", &to])
            .exits(0);
    }
    std::fs::write(dir.path().join("tests/deep/good.test.json"), CASE).unwrap();
    std::fs::write(dir.path().join("tests/deep/bad.test.json"), "{not json").unwrap();
    let ran = dir.run(&["port", "tests", "--out", "ported"]).exits(1);
    assert!(
        ran.text().contains("1 ported, 0 skipped, 1 failed"),
        "{}",
        ran.text()
    );
    assert!(ran.err.contains("bad.snbt"), "{}", ran.err);
    assert!(!dir.path().join("ported/deep/bad.litematic").exists());

    let info = dir.info("ported/deep/good.litematic");
    assert_eq!(info["embedded_test"]["cases"], 1);
    dir.run(&["test", "ported"]).exits(0);
}

#[test]
fn test_reports_a_structure_it_cannot_simulate() {
    let dir = TempDir::new("refused");
    let write = |name: &str, size: &str| {
        let snbt = format!("{{size:[{size}],palette:[{{Name:\"minecraft:stone\"}}],blocks:[{{pos:[0,0,0],state:0}}],entities:[],DataVersion:4000}}");
        std::fs::write(dir.path().join(format!("{name}.snbt")), snbt).unwrap();
        std::fs::write(dir.path().join(format!("{name}.test.json")), CASE).unwrap();
    };
    write("small", "1,1,1");
    write("huge", "3000,3000,3000");
    write("largest", "2147483647,2147483647,2147483647");
    let ran = dir.run(&["test", "--path", "."]).exits(1);
    assert!(
        ran.text().contains("too large to simulate"),
        "{}",
        ran.text()
    );
    assert!(ran.text().contains("1 pass"), "{}", ran.text());
    assert!(!ran.err.contains("panicked"), "{}", ran.err);
}

#[test]
fn flow_inspects_natively_and_hands_the_rest_to_the_runtime() {
    let dir = TempDir::new("flow");
    let flow =
        r#"{"version":1,"name":"Tower","nodes":[{"id":"height","type":"input"}],"edges":[]}"#;
    std::fs::write(dir.path().join("tower.json"), flow).unwrap();
    let info = dir
        .run(&["flow", "inspect", "tower.json", "--json"])
        .exits(0)
        .json();
    assert_eq!(
        (&info["name"], &info["nodeCount"]),
        (&"Tower".into(), &1.into())
    );
    assert_eq!(info["inputs"][0]["id"], "height");
    let piped = dir
        .pipe(&["flow", "inspect", "-", "--json"], flow.as_bytes())
        .exits(0)
        .json();
    assert_eq!(piped, info);
    std::fs::write(dir.path().join("broken.json"), "{").unwrap();
    dir.run(&["flow", "inspect", "broken.json"]).exits(2);
    dir.run(&["flow", "inspect", "missing.json"]).exits(2);

    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("skipped the runtime half: no node");
        return;
    }
    let runtime = "process.stdout.write(JSON.stringify(process.argv.slice(2))); process.exit(7);";
    std::fs::write(dir.path().join("runtime.mjs"), runtime).unwrap();
    let args = [
        "flow",
        "tower.json",
        "--runtime",
        "runtime.mjs",
        "-i",
        "height=12",
        "-o",
        "out.schem",
    ];
    let argv = dir.run(&args).exits(7).json();
    assert_eq!(argv[0], "tower.json");
    let argv: Vec<&str> = argv
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(argv.windows(2).any(|w| w[1] == "height=12"), "{argv:?}");
    assert!(argv.windows(2).any(|w| w[1] == "out.schem"), "{argv:?}");
}

#[cfg(feature = "mesh")]
#[test]
fn mesh_writes_the_kind_of_file_it_is_asked_for() {
    let dir = TempDir::new("mesh");
    let lamp = dir.slow_lamp();
    dir.run(&["mesh", lamp, "-o", "lamp.glb"]).exits(0);
    let glb = std::fs::read(dir.path().join("lamp.glb")).unwrap();
    assert_eq!(&glb[..4], b"glTF");
    assert_eq!(
        u32::from_le_bytes(glb[8..12].try_into().unwrap()) as usize,
        glb.len()
    );
    let usdz = dir.run(&["mesh", lamp, "--to", "usdz", "-o", "-"]).exits(0);
    assert_eq!(&usdz.out[..4], b"PK\x03\x04");
    let bad = dir
        .run(&["mesh", lamp, "--to", "nope", "-o", "x.nope"])
        .exits(2);
    assert!(bad.err.contains("nope"), "{}", bad.err);
}

#[cfg(feature = "mesh")]
#[test]
fn animate_exports_the_simulated_ticks() {
    let dir = TempDir::new("animate");
    let lamp = dir.slow_lamp();
    dir.run(&["convert", lamp, "--to", "structure_snbt", "-o", "lamp.snbt"])
        .exits(0);
    let args = [
        "animate",
        "lamp.snbt",
        "--use",
        "0:0,1,0",
        "--ticks",
        "12",
        "-o",
        "lamp.glb",
        "--timeline-json",
        "lamp.json",
    ];
    dir.run(&args).exits(0);
    let read = |name: &str| std::fs::read(dir.path().join(name)).unwrap();
    assert_eq!(&read("lamp.glb")[..4], b"glTF");
    let timeline: Value = serde_json::from_slice(&read("lamp.json")).unwrap();
    let lit = timeline["events"].as_array().unwrap().iter().any(|event| {
        event["block"] == "minecraft:redstone_lamp" && event["props"]["lit"] == "true"
    });
    assert!(lit, "{timeline}");
    let bad = dir.run(&["animate", "lamp.snbt", "--pack", "none.zip", "-o", "x.glb"]);
    assert!(bad.exits(2).err.contains("none.zip"));
}

#[test]
fn scene_refuses_a_build_no_command_could_read() {
    let dir = TempDir::new("scene");
    for far in ["5000000,0,0", "2147483647,0,0", "-2147483648,2147483647,0"] {
        let set = format!("{far}=minecraft:stone");
        let ran = dir
            .run(&[
                "scene",
                "--set",
                "0,0,0=minecraft:stone",
                "--set",
                &set,
                "-o",
                "far.litematic",
            ])
            .exits(2);
        assert!(ran.err.contains("bounds"), "{}", ran.err);
        assert!(!dir.path().join("far.litematic").exists());
    }
}
