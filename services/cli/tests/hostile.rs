//! Every subcommand with every argument broken, and every file it reads corrupted.
//!
//! A bad argument or file is the user's mistake to fix: exit code 2 and a message, never a
//! panic, a crash or a run without end.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

mod common;
use common::TempDir;

const TOO_SLOW: Duration = Duration::from_secs(20);

/// Run in `dir` and return the exit code and stderr, or why it must fail the test.
fn run(dir: &Path, args: &[String]) -> Result<(i32, String), String> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_nucleation"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn: {e}"))?;
    let stderr = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = std::io::Read::read_to_end(&mut { stderr }, &mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > TOO_SLOW {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("still running after {TOO_SLOW:?}"));
        }
        std::thread::sleep(Duration::from_millis(3));
    };
    let stderr = reader.join().unwrap();
    match status.code() {
        Some(code @ 0..=2) if !stderr.contains("panicked at") => {
            if code == 2 && stderr.trim().is_empty() {
                return Err("exit code 2 without a message".into());
            }
            Ok((code, stderr))
        }
        other => Err(format!(
            "exit {other:?}: {}",
            stderr.trim().chars().take(400).collect::<String>()
        )),
    }
}

/// Run every command, several at a time, and list the ones that misbehaved.
fn survey(dir: &Path, commands: Vec<Vec<String>>) {
    let (next, failures) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(args) = commands.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(why) = run(dir, args) {
                        let shown: Vec<String> =
                            args.iter().map(|a| a.chars().take(60).collect()).collect();
                        failures
                            .lock()
                            .unwrap()
                            .push(format!("{shown:?}\n    {why}"));
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    assert!(
        failures.is_empty(),
        "{} of {} commands:\n{}",
        failures.len(),
        commands.len(),
        failures.join("\n")
    );
}

/// A working command line per subcommand. `door.litematic` and the rest come from `setup`.
const COMMANDS: &[&str] = &[
    "test --path case.snbt --filter x --json --trace-window 4",
    "port --path case.snbt --max-ticks 50 --out ported",
    "info door.litematic --json",
    "inspect door.litematic --json",
    "convert door.litematic -o out.schem --to schematic --format-version v3",
    "door-stats door.litematic --aperture -6,1,0:-6,1,0 --input -8,1,1 --origin 0,0,0 --ticks 20 --warmup 4 --json --timeline cycle.jsonl",
    "door-stats door.litematic --size 1x1 --plane yz --center -6,1,0 --ticks 20 --cycles 2",
    "door-stats door.litematic --frequency --cycles 2 --max-dwell 4 --size 1x1 --corner -6,1,0 --ticks 10",
    "door-stats door.litematic --preview p.png --preview-only --aperture -6,1,0:-6,1,0 --no-color",
    "door-stats door.litematic --near -6,1,0 --list-inputs",
    "evolve door.litematic -o evolved.litematic --to litematic --generations 1 --population 2 --elitism 1 --seed 1 --seeds 1 --preset door --uses 1 --dwell 8 --warmup 4 --ticks 20 --threads 1 --json",
    "fuzz door.litematic --seeds 1 --seed-start 0 --origins 1x1x2 --spam-clicks 4,8 --preset door --input -8,1,1 --uses 1 --dwell 8 --warmup 4 --ticks 20 --threads 1 --json --save-failure fail.json",
    "replay replay.json --schematic door.litematic --preset door --json",
    "query block-entities door.litematic --id minecraft:chest --nbt --limit 3",
    "query entities door.litematic --limit 0",
    "scene door.litematic --set 0,5,0=minecraft:stone --cuboid 0,6,0:2,6,2 --sphere 0,12,0 --radius 2 --block minecraft:glass --name n --data-version 4000 --to litematic -o scene.litematic",
    "diff door.litematic door.litematic --preset exact --json",
    "mesh door.litematic -o out.glb --to glb --pack nopack.zip",
    "render door.litematic -o out.png --pack nopack.zip --width 64 --height 64",
    "animate case.snbt --ticks 4 --tick-ms 50 --settle 2 --use 1:0,0,0 --place 1:0,1,0=minecraft:stone --break 2:0,1,0 --pack nopack.zip -o out.glb",
    "sdf --expr sphere(p,4) --bounds -5,-5,-5,5,5,5 --block minecraft:stone --palette minecraft:stone,minecraft:glass --name n --to schem -o sdf.schem",
    "worldgen --preset karst --chunks 0,0,0,0 --y-range 0,16 -o world",
    "flow inspect flow.json --json",
    "man --install nowhere",
];

const HOSTILE: &[&str] = &[
    "",
    "-",
    "--",
    "0",
    "-1",
    "1.5",
    "2147483647",
    "99999999999999999999",
    "NaN",
    "1e300",
    "-2147483648,0,0",
    "2147483647,2147483647,2147483647",
    "0,0,0:2147483647,0,0",
    "0,0,0,2147483647,2147483647,2147483647",
    "2147483647,0,0=minecraft:stone",
    ",,,",
    "=",
    "[[[[(((",
    "é\u{202e}😀",
    "../nope/x",
];

fn words(line: &str) -> Vec<String> {
    line.split(' ').map(str::to_string).collect()
}

fn setup(dir: &Path) {
    let build = "scene --set -8,0,0=minecraft:stone --set -8,0,1=minecraft:stone \
        --set -8,1,0=minecraft:sticky_piston[facing=east,extended=false] --set -7,1,0=minecraft:gold_block \
        --set -8,1,1=minecraft:lever[face=floor,facing=north,powered=false] -o";
    let build = build.split_whitespace().collect::<Vec<_>>().join(" ");
    for (name, to) in [
        ("door.litematic", "litematic"),
        ("door.schem", "schematic"),
        ("case.snbt", "structure_snbt"),
        ("door.nusn", "snapshot"),
        ("door.mcstructure", "mcstructure"),
        ("door.nbt", "structure_nbt"),
    ] {
        let got = run(dir, &words(&format!("{build} {name} --to {to}")));
        assert!(matches!(&got, Ok((0, _))), "{name}: {got:?}");
    }
    let case = r#"{"name":"x","checks":[{"tick":1,"expect":"blocks","blocks":{"0,0,0":"minecraft:stone"}}]}"#;
    std::fs::write(dir.join("case.test.json"), case).unwrap();
    std::fs::write(
        dir.join("flow.json"),
        r#"{"version":1,"nodes":[],"edges":[]}"#,
    )
    .unwrap();
    let scenario = r#"{"schematic":"door.litematic","origin":[0,0,0],"rng_seed":1,"warmup_ticks":4,
        "actions":[{"tick":0,"kind":"use_block","pos":[0,1,1]}],"settle_ticks":20,"stop_on_quiescent":true,"label":null}"#;
    std::fs::write(dir.join("replay.json"), scenario).unwrap();
    std::fs::write(dir.join("nopack.zip"), b"not a zip").unwrap();
}

#[test]
fn every_command_survives_every_broken_argument() {
    let tmp = TempDir::new("arguments");
    setup(&tmp.0);
    let mut commands = vec![
        vec![],
        vec![String::new()],
        words("no-such-command"),
        words("--help"),
    ];
    let mut unusable = Vec::new();
    for line in COMMANDS {
        let valid = words(line);
        // Otherwise the broken versions would all stop at the same first mistake.
        let got = run(&tmp.0, &valid);
        let needs_pack = line.contains("--pack");
        if !(matches!(&got, Ok((0..=1, _))) || needs_pack) {
            unusable.push(format!("{line}\n    {got:?}"));
        }
        for i in 1..valid.len() {
            let mut missing = valid.clone();
            missing.remove(i);
            commands.push(missing);
            commands.push(valid[..i].to_vec());
            for bad in HOSTILE {
                let mut broken = valid.clone();
                broken[i] = bad.to_string();
                commands.push(broken);
            }
        }
    }
    assert!(
        unusable.is_empty(),
        "these should work:\n{}",
        unusable.join("\n")
    );
    survey(&tmp.0, commands);
}

#[test]
fn every_reader_survives_corrupted_files() {
    let tmp = TempDir::new("files");
    let dir = &tmp.0;
    setup(dir);
    let mut names = Vec::new();
    let mut add = |name: String, bytes: &[u8]| {
        std::fs::write(dir.join(&name), bytes).unwrap();
        names.push(name);
    };
    add("empty.litematic".into(), b"");
    add(
        "text.snbt".into(),
        b"{size:[2147483647,2147483647,2147483647],palette:[],blocks:[],entities:[]}",
    );
    add(
        "deep.snbt".into(),
        format!("{{a:{}", "[".repeat(200_000)).as_bytes(),
    );
    add(
        "gzip.schem".into(),
        &[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3, 1, 2, 3],
    );
    add("zip.zip".into(), b"PK\x03\x04nonsense");
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |n: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 33) % n as u64) as usize
    };
    for valid in [
        "door.litematic",
        "door.schem",
        "case.snbt",
        "door.nusn",
        "door.mcstructure",
        "door.nbt",
    ] {
        let whole = std::fs::read(dir.join(valid)).unwrap();
        let ext = valid.split_once('.').unwrap().1;
        for i in 0..6 {
            add(format!("cut{i}-{valid}"), &whole[..whole.len() * i / 6]);
            let mut bytes = whole.clone();
            for _ in 0..=i * 3 {
                let at = next(bytes.len());
                bytes[at] = next(256) as u8;
            }
            add(format!("flip{i}.{ext}"), &bytes);
        }
    }
    let mut commands = Vec::new();
    for name in &names {
        for line in [
            "info FILE --json",
            "convert FILE -o out.litematic",
            "query entities FILE --nbt",
            "query block-entities FILE --nbt",
            "scene FILE --set 0,0,0=minecraft:stone -o out.schem",
            "diff FILE door.litematic",
            "test FILE",
            "port FILE --out ported",
            "door-stats FILE --ticks 5",
            "fuzz FILE --seeds 1 --ticks 5 --threads 1",
            "flow inspect FILE",
            "replay FILE",
            "test --specs FILE",
            "animate FILE --ticks 2 -o out.glb --pack nopack.zip",
            "sdf --graph FILE -o out.schem",
            "sdf --expr-file FILE -o out.schem",
        ] {
            commands.push(words(&line.replace("FILE", name)));
        }
    }
    survey(dir, commands);
}
