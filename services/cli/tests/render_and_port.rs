//! `nucleation test --render` and `nucleation port` on an Anvil oracle world, end to end.

use std::path::Path;
use std::process::Command;

use mc_test::oracle_world::generate::{write_world, Draft};
use serde_json::Value;

mod common;
use common::TempDir;

struct Ran {
    code: i32,
    out: String,
    err: String,
}

fn run(dir: &TempDir, args: &[&str]) -> Ran {
    let out = Command::new(env!("CARGO_BIN_EXE_nucleation"))
        .args(args)
        .current_dir(dir.path())
        .env_remove("NUCLEATION_PACK")
        .output()
        .unwrap();
    Ran {
        code: out.status.code().expect("ended by a signal"),
        out: String::from_utf8_lossy(&out.stdout).into_owned(),
        err: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

impl Ran {
    fn exits(self, code: i32) -> Self {
        assert_eq!(self.code, code, "{}\n{}", self.out, self.err);
        self
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.out)
            .unwrap_or_else(|e| panic!("not one JSON document: {e}\n{}\n{}", self.out, self.err))
    }
}

/// An oracle world of two plots, `dust_line` and `lamp_switch`, in the folder `world`.
fn oracle_world(dir: &TempDir) {
    let plots = [
        Draft::new("dust_line", "dust", "Dust from a lever", [5, 2, 3])
            .doc("Dust loses one strength per block.")
            .row([0, 1, 1], "lever dust*3")
            .click([0, 1, 1], &[2, 10])
            .is(3, [1, 1, 1], "redstone_wire[power=15]")
            .is(3, [3, 1, 1], "redstone_wire[power=13]")
            .is(11, [3, 1, 1], "redstone_wire[power=0]"),
        Draft::new("lamp_switch", "torches", "A lamp beside a lever", [4, 2, 3])
            .doc("A lamp lights at once.")
            .row([0, 1, 1], "lever dust lamp")
            .click([0, 1, 1], &[2])
            .is(3, [2, 1, 1], "redstone_lamp[lit=true]"),
    ];
    write_world(&dir.path().join("world"), &plots).unwrap();
}

/// Every file below `dir`, relative to it and in order.
fn files(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let name = path.strip_prefix(root).unwrap().to_str().unwrap();
                out.push(name.replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[test]
fn port_turns_oracle_plots_into_schems_that_test_themselves() {
    let dir = TempDir::new("port-oracle");
    oracle_world(&dir);
    let ran = run(
        &dir,
        &["port", "world", "--out", "ported", "--format", "schem"],
    )
    .exits(0);
    assert!(
        ran.out.contains("2 ported, 0 skipped, 0 failed"),
        "{}",
        ran.out
    );
    let ported = dir.path().join("ported");
    assert_eq!(
        files(&ported),
        ["dust/dust_line.schem", "torches/lamp_switch.schem"]
    );

    // Sponge schematics are gzipped NBT, and carry the test with them.
    let bytes = std::fs::read(ported.join("dust/dust_line.schem")).unwrap();
    assert_eq!(bytes[..2], [0x1f, 0x8b]);
    let info = run(&dir, &["info", "ported/dust/dust_line.schem", "--json"])
        .exits(0)
        .json();
    assert_eq!(info["embedded_test"]["cases"], 1, "{info}");

    let doc = run(&dir, &["test", "ported", "--json"]).exits(0).json();
    assert_eq!(doc["summary"]["pass"], 2, "{doc}");
    assert_eq!(doc["summary"]["files"], 2, "{doc}");
}

#[test]
fn port_filters_oracle_plots_and_defaults_to_litematic() {
    let dir = TempDir::new("port-filter");
    oracle_world(&dir);
    run(
        &dir,
        &[
            "port",
            "world",
            "--out",
            "ported",
            "--filter",
            "lamp_switch",
        ],
    )
    .exits(0);
    assert_eq!(
        files(&dir.path().join("ported")),
        ["torches/lamp_switch.litematic"]
    );
    run(&dir, &["test", "ported"]).exits(0);
    run(&dir, &["port", "world", "--out", "x", "--format", "nbt"]).exits(2);
    assert!(!dir.path().join("x").exists());
}

/// The path and status of every row, in order.
fn rows(doc: &Value) -> Vec<(&str, &str)> {
    let files = doc["files"].as_array().unwrap();
    files
        .iter()
        .map(|f| (f["path"].as_str().unwrap(), f["status"].as_str().unwrap()))
        .collect()
}

#[test]
fn a_scan_skips_the_files_saved_beside_a_schematic() {
    let dir = TempDir::new("scan-media");
    oracle_world(&dir);
    let port = ["port", "world", "--out", "builds", "--format", "schem"];
    run(&dir, &port).exits(0);
    let beside = |name: &str| dir.path().join("builds/dust").join(name);
    for (name, bytes) in [
        ("dust_line.gif", &b"GIF89a"[..]),
        ("dust_line.png", b"\x89PNG\r\n\x1a\n"),
        ("dust_line.PNG.bak", b"\x89PNG\r\n\x1a\n"),
        ("dust_line.mp4", b"\0\0\0\x18ftypmp42"),
        ("dust_line.slime", b"engine"),
        ("dust_line.json", b"{}"),
        ("README.md", b"# Dust"),
        ("pack.zip", b"PK\x03\x04"),
        ("LICENSE", b"MIT"),
    ] {
        std::fs::write(beside(name), bytes).unwrap();
    }
    let expected = [
        ("builds/dust/dust_line.schem", "ran"),
        ("builds/torches/lamp_switch.schem", "ran"),
    ];
    let scan = ["test", "builds", "--json"];
    let doc = run(&dir, &scan).exits(0).json();
    assert_eq!(rows(&doc), expected, "{doc}");
    assert_eq!(doc["summary"]["pass"], 2, "{doc}");

    // The descriptor a schematic was made from is not a second row.
    let descriptor = r#"{"name":"d","checks":[{"tick":1,"expect":"quiescent"}]}"#;
    std::fs::write(beside("dust_line.test.json"), descriptor).unwrap();
    let doc = run(&dir, &scan).exits(0).json();
    assert_eq!(rows(&doc), expected, "{doc}");

    // Extensions are matched in any case, and a damaged schematic still fails.
    std::fs::write(beside("damaged.SCHEM"), b"GIF89a").unwrap();
    let doc = run(&dir, &scan).exits(1).json();
    assert_eq!(rows(&doc)[0], ("builds/dust/damaged.SCHEM", "broken"));
    assert_eq!(doc["summary"]["broken"], 1, "{doc}");

    // A file named directly is read whatever it is called.
    std::fs::copy(beside("dust_line.schem"), beside("renamed.bin")).unwrap();
    run(&dir, &["test", "builds/dust/renamed.bin"]).exits(0);
    run(&dir, &["test", "builds/dust/dust_line.gif"]).exits(1);
}

#[test]
fn a_descriptor_nothing_embeds_is_not_dropped_from_a_scan() {
    let dir = TempDir::new("scan-descriptor");
    let scene = [
        "scene",
        "--set",
        "0,0,0=minecraft:stone",
        "-o",
        "lamp.schem",
    ];
    run(&dir, &scene).exits(0);
    let case = r#"{"name":"lamp","checks":[{"tick":1,"expect":"quiescent"}]}"#;
    std::fs::write(dir.path().join("lamp.test.json"), case).unwrap();
    let doc = run(&dir, &["test", ".", "--json"]).exits(1).json();
    assert_eq!(doc["summary"]["unported"], 1, "{doc}");
    assert_eq!(doc["summary"]["broken"], 1, "{doc}");
}

#[cfg(feature = "render")]
mod render {
    use super::*;

    const SIZE: [&str; 6] = [
        "--render-format",
        "png",
        "--width",
        "160",
        "--height",
        "120",
    ];

    /// `good.snbt`, whose test passes, and `bad.snbt`, whose test does not.
    fn suite(dir: &TempDir) {
        let set = [
            "0,0,0=minecraft:stone",
            "1,0,0=minecraft:gold_block",
            "0,1,0=minecraft:oak_planks",
        ];
        for (name, expected) in [("good", "stone"), ("bad", "dirt")] {
            let file = format!("suite/{name}.snbt");
            std::fs::create_dir_all(dir.path().join("suite")).unwrap();
            let mut args = vec!["scene"];
            for block in &set {
                args.extend(["--set", block]);
            }
            args.extend(["-o", &file]);
            run(dir, &args).exits(0);
            let case = format!(
                r#"{{"name":"{name}","checks":[{{"tick":2,"expect":"blocks","blocks":{{"0,0,0":"minecraft:{expected}"}}}}]}}"#
            );
            std::fs::write(dir.path().join(format!("suite/{name}.test.json")), case).unwrap();
        }
    }

    /// Runs `nucleation test … --json`. `None` on a machine that cannot render at all.
    fn test(dir: &TempDir, code: i32, args: &[&str]) -> Option<Value> {
        let mut all = vec!["test", "--json"];
        all.extend(args);
        let ran = run(dir, &all).exits(code);
        if ran.err.contains("No GPU adapter found") {
            eprintln!("skipped: no GPU adapter");
            return None;
        }
        assert!(!ran.err.contains("render warning"), "{}", ran.err);
        Some(ran.json())
    }

    /// The render path reported for the only case of the file called `name`.
    fn reported<'a>(doc: &'a Value, name: &str) -> Option<&'a str> {
        let files = doc["files"].as_array().unwrap();
        let file = files
            .iter()
            .find(|f| f["path"].as_str().unwrap().contains(name))
            .unwrap_or_else(|| panic!("{name} is not in {doc}"));
        file["cases"][0].get("render").map(|p| p.as_str().unwrap())
    }

    fn image(dir: &TempDir, path: &str) -> image::RgbaImage {
        let bytes = std::fs::read(dir.path().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
        image::load_from_memory(&bytes).unwrap().to_rgba8()
    }

    #[test]
    fn render_reports_a_picture_of_every_case() {
        let dir = TempDir::new("render-all");
        suite(&dir);
        let mut args = vec!["suite", "--render", "shots"];
        args.extend(SIZE);
        let Some(doc) = test(&dir, 1, &args) else {
            return;
        };
        assert_eq!(doc["summary"]["pass"], 1);
        assert_eq!(doc["summary"]["fail"], 1);
        for name in ["good", "bad"] {
            let path = reported(&doc, name).unwrap_or_else(|| panic!("no render of {name}: {doc}"));
            assert!(path.ends_with(&format!("{name}.png")), "{path}");
            let picture = image(&dir, path);
            assert_eq!(picture.dimensions(), (160, 120));
            let first = picture.get_pixel(0, 0);
            assert!(picture.pixels().any(|p| p != first), "{path} is blank");
        }
        assert_eq!(files(&dir.path().join("shots")), ["bad.png", "good.png"]);
    }

    #[test]
    fn renders_saved_among_the_schematics_do_not_break_the_next_run() {
        let dir = TempDir::new("render-beside");
        oracle_world(&dir);
        let port = ["port", "world", "--out", "builds", "--format", "schem"];
        run(&dir, &port).exits(0);
        for format in ["gif", "png"] {
            let args = [
                "builds/dust",
                "--render",
                "builds/dust",
                "--render-format",
                format,
                "--width",
                "96",
                "--height",
                "64",
            ];
            if test(&dir, 0, &args).is_none() {
                return;
            }
        }
        assert_eq!(
            files(&dir.path().join("builds/dust")),
            ["dust_line.gif", "dust_line.png", "dust_line.schem"]
        );
        let doc = run(&dir, &["test", "builds/dust", "--json"])
            .exits(0)
            .json();
        assert_eq!(rows(&doc), [("builds/dust/dust_line.schem", "ran")]);
    }

    #[test]
    fn render_failures_leaves_out_what_passes() {
        let dir = TempDir::new("render-failures");
        suite(&dir);
        let mut args = vec!["suite", "--render-failures", "shots"];
        args.extend(SIZE);
        let Some(doc) = test(&dir, 1, &args) else {
            return;
        };
        assert_eq!(reported(&doc, "good"), None);
        assert!(reported(&doc, "bad").is_some(), "{doc}");
        assert_eq!(files(&dir.path().join("shots")), ["bad.png"]);

        // The table names the picture too.
        let ran = run(
            &dir,
            &[
                "test",
                "suite",
                "--render-failures",
                "again",
                "--render-format",
                "png",
            ],
        );
        assert!(ran.exits(1).out.contains("bad.png"));
    }

    #[test]
    fn camera_flags_move_the_camera() {
        let dir = TempDir::new("render-camera");
        suite(&dir);
        let views: [&[&str]; 6] = [
            &[],
            &["--yaw", "200"],
            &["--pitch", "80"],
            &["--zoom", "0.5"],
            &["--sphere-fit"],
            &["--camera", "0:200,10,0.7"],
        ];
        let mut pictures = Vec::new();
        for (n, view) in views.iter().enumerate() {
            let shots = format!("shots{n}");
            let mut args = vec!["suite", "--filter", "good", "--render", &shots];
            args.extend(SIZE);
            args.extend(*view);
            let Some(doc) = test(&dir, 0, &args) else {
                return;
            };
            pictures.push(image(&dir, reported(&doc, "good").unwrap()));
        }
        for a in 0..views.len() {
            for b in 0..a {
                assert!(
                    pictures[a] != pictures[b],
                    "{:?} and {:?} look the same",
                    views[a],
                    views[b]
                );
            }
        }
    }

    #[test]
    fn the_default_is_an_animation_that_follows_camera_keys() {
        let dir = TempDir::new("render-gif");
        suite(&dir);
        let args = [
            "suite",
            "--filter",
            "good",
            "--render",
            "shots",
            "--width",
            "96",
            "--height",
            "64",
            "--fps",
            "10",
            "--hold-start-ms",
            "0",
            "--hold-end-ms",
            "100",
            "--camera",
            "0:0,30,1",
            "--camera",
            "2:90,30,1,0.5,0,0",
        ];
        let Some(doc) = test(&dir, 0, &args) else {
            return;
        };
        let path = reported(&doc, "good").unwrap();
        assert!(path.ends_with("good.gif"), "{path}");
        let bytes = std::fs::read(dir.path().join(path)).unwrap();
        assert_eq!(&bytes[..4], b"GIF8");
        // The logical screen size, little-endian.
        assert_eq!(bytes[6..10], [96, 0, 64, 0]);
        // One graphic control extension for each frame.
        let frames = bytes.windows(3).filter(|w| w == b"\x21\xf9\x04").count();
        assert!(frames > 1, "{frames} frame(s)");
    }

    #[test]
    fn oracle_plots_are_rendered_too() {
        let dir = TempDir::new("render-oracle");
        oracle_world(&dir);
        let mut args = vec!["world", "--filter", "lamp_switch", "--render", "shots"];
        args.extend(SIZE);
        let Some(doc) = test(&dir, 0, &args) else {
            return;
        };
        assert_eq!(files(&dir.path().join("shots")), ["lamp_switch.png"]);
        let path = doc["files"][0]["cases"][0]["render"].as_str().unwrap();
        assert_eq!(image(&dir, path).dimensions(), (160, 120));
    }

    #[test]
    fn bad_camera_and_format_flags_are_refused() {
        let dir = TempDir::new("render-refused");
        suite(&dir);
        for bad in [
            ["--render-format", "bmp"],
            ["--width", "0"],
            ["--zoom", "0"],
            ["--yaw", "NaN"],
            ["--fps", "0"],
            ["--camera", "0:1,2"],
            ["--camera", "0:1,2,-3"],
            ["--camera", "soon:1,2,3"],
            ["--pack", "missing.zip"],
        ] {
            let ran = run(
                &dir,
                &["test", "suite", "--render", "shots", bad[0], bad[1]],
            )
            .exits(2);
            assert!(!ran.err.is_empty(), "{bad:?}");
        }
    }
}

/// A build without the renderer still runs tests, and says so when it is asked
/// for pictures instead of leaving them out.
#[cfg(not(feature = "render"))]
#[test]
fn without_the_renderer_tests_run_and_pictures_are_refused() {
    let dir = TempDir::new("no-render");
    oracle_world(&dir);
    let args = ["test", "world", "--filter", "lamp_switch", "--json"];
    let doc = run(&dir, &args).exits(0).json();
    assert_eq!(doc["summary"]["pass"], 1, "{doc}");

    for flag in ["--render", "--render-failures"] {
        let ran = run(&dir, &["test", "world", flag, "shots"]).exits(2);
        assert!(ran.err.contains("compiled out"), "{}", ran.err);
        assert!(ran.err.contains("--features render"), "{}", ran.err);
    }
    assert!(!dir.path().join("shots").exists());
}
