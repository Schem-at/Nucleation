//! `nucleation doctor [--json]`: is everything here that the commands and the
//! SDKs need at run time? One line per check, and one line that fixes it when
//! it fails.
//!
//! This looks at the machine the CLI runs on. `tools/doctor.sh` is its
//! counterpart for people building Nucleation.
//!
//! A `problem` breaks something and exits 1. `optional` only means that one
//! optional feature is unavailable, so it never fails a script.

use std::path::Path;
use std::process::Command;

use nucleation::tick::{Pos, TickSettleMode};
use nucleation::UniversalSchematic;

const GIB: u64 = 1 << 30;
/// Less than this and a render or a world export may not fit.
const DISK_FLOOR: u64 = GIB;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Ok,
    Optional,
    Problem,
}

impl Status {
    fn word(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Optional => "optional",
            Self::Problem => "problem",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Check {
    name: &'static str,
    status: Status,
    detail: String,
    /// One line to run (or, where no command can do it, to follow).
    fix: Option<String>,
}

impl Check {
    fn ok(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            status: Status::Ok,
            detail: detail.into(),
            fix: None,
        }
    }

    fn optional(name: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            name,
            status: Status::Optional,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }

    fn problem(name: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            status: Status::Problem,
            ..Self::optional(name, detail, fix)
        }
    }
}

pub(crate) fn doctor_main(args: impl Iterator<Item = String>) {
    use std::io::Write as _;
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            _ => crate::usage_and_exit(),
        }
    }
    let checks = [
        simulator(),
        jit(),
        ffmpeg(),
        pack(),
        disk(),
        python(),
        node(),
        java(),
    ];
    let report = if json {
        as_json(&checks)
    } else {
        text(&checks)
    };
    // A closed pipe (`| head`) is fine.
    let _ = std::io::stdout().write_all(report.as_bytes());
    std::process::exit(i32::from(!healthy(&checks)));
}

fn healthy(checks: &[Check]) -> bool {
    checks.iter().all(|c| c.status != Status::Problem)
}

fn text(checks: &[Check]) -> String {
    let mut out = format!("nucleation {}\n\n", env!("CARGO_PKG_VERSION"));
    let width = checks.iter().map(|c| c.name.len()).max().unwrap_or(0);
    for check in checks {
        out.push_str(&format!(
            "  {:10}  {:width$}  {}\n",
            format!("[{}]", check.status.word()),
            check.name,
            check.detail
        ));
        if let Some(fix) = &check.fix {
            out.push_str(&format!("  {:10}  {:width$}  fix: {fix}\n", "", ""));
        }
    }
    let count = |status| checks.iter().filter(|c| c.status == status).count();
    out.push_str(&match (count(Status::Problem), count(Status::Optional)) {
        (0, 0) => "\neverything works\n".to_string(),
        (0, _) => "\nready; what is marked [optional] only matters if you use it\n".to_string(),
        (1, _) => "\n1 problem\n".to_string(),
        (n, _) => format!("\n{n} problems\n"),
    });
    out
}

fn as_json(checks: &[Check]) -> String {
    let rows: Vec<_> = checks
        .iter()
        .map(|c| {
            serde_json::json!({
                "name": c.name,
                "status": c.status.word(),
                "detail": c.detail,
                "fix": c.fix,
            })
        })
        .collect();
    let report = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "ok": healthy(checks),
        "checks": rows,
    });
    format!("{report:#}\n")
}

/// Run a lever, a wire and a lamp through the engine, rather than report that
/// it was linked.
fn simulator() -> Check {
    const NAME: &str = "simulator";
    match std::panic::catch_unwind(light_a_lamp) {
        Ok(Ok(())) => Check::ok(NAME, "mc-tick lit a test lamp"),
        Ok(Err(why)) => broken_simulator(&why),
        Err(_) => broken_simulator("the engine panicked"),
    }
}

fn broken_simulator(why: &str) -> Check {
    Check::problem(
        "simulator",
        format!("mc-tick failed its self-test: {why}"),
        "cargo install --path services/cli --force",
    )
}

fn light_a_lamp() -> Result<(), String> {
    let mut build = UniversalSchematic::new("doctor".to_string());
    for (x, y, block) in [
        (0, 0, "minecraft:stone"),
        (1, 0, "minecraft:stone"),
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
        (2, 1, "minecraft:redstone_lamp[lit=false]"),
    ] {
        build
            .set_block_from_string(x, y, 0, block)
            .map_err(|e| e.to_string())?;
    }
    let mut sim =
        nucleation::tick::from_schematic(&build, TickSettleMode::Placement, Pos::new(0, 0, 0), &[])
            .map_err(|e| e.to_string())?;
    sim.use_block(Pos::new(0, 1, 0));
    sim.run(4);
    let lamp = sim
        .registry()
        .descriptor(sim.world().get(Pos::new(2, 1, 0)))
        .unwrap_or("an unknown block");
    if lamp.contains("lit=true") {
        Ok(())
    } else {
        Err(format!("the lamp ended as {lamp}"))
    }
}

/// The JIT belongs to the MCP server; everything else runs the interpreter.
fn jit() -> Check {
    if cfg!(feature = "mcp") {
        Check::ok("jit", "native circuit compiler built in, for `mcp`")
    } else {
        Check::optional(
            "jit",
            "not in this build; only `nucleation mcp` uses it",
            "cargo install --path services/cli --features mcp",
        )
    }
}

/// The encoder each container needs. GIF and PNG are encoded in-process.
const ENCODERS: [(&str, &str); 3] = [
    ("libx264", "mp4"),
    ("libvpx-vp9", "webm"),
    ("prores_ks", "mov"),
];

fn ffmpeg() -> Check {
    if !cfg!(feature = "render") {
        return Check::ok("ffmpeg", "not needed: this build does not render");
    }
    let ask = |flag: &str| {
        let out = Command::new("ffmpeg")
            .args(["-hide_banner", flag])
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    judge_ffmpeg(ask("-version"), ask("-encoders"))
}

fn judge_ffmpeg(version: Option<String>, encoders: Option<String>) -> Check {
    const NAME: &str = "ffmpeg";
    let Some(version) = version else {
        return Check::optional(
            NAME,
            "not on PATH; mp4, webm and mov need it (gif and png do not)",
            install(&FFMPEG),
        );
    };
    let version = version
        .split_whitespace()
        .nth(2)
        .unwrap_or("of unknown version")
        .to_string();
    let encoders = encoders.unwrap_or_default();
    let missing: Vec<String> = ENCODERS
        .iter()
        .filter(|(encoder, _)| !encoders.split_whitespace().any(|word| word == *encoder))
        .map(|(encoder, container)| format!("{container} ({encoder})"))
        .collect();
    if missing.is_empty() {
        Check::ok(NAME, format!("{version}, encodes mp4, webm and mov"))
    } else {
        Check::optional(
            NAME,
            format!("{version} cannot encode {}", missing.join(", ")),
            install(&FFMPEG),
        )
    }
}

/// How each package manager installs one tool, and where to get it without any.
struct Package {
    brew: &'static str,
    apt: &'static str,
    dnf: &'static str,
    pacman: &'static str,
    winget: &'static str,
    page: &'static str,
}

const FFMPEG: Package = Package {
    brew: "ffmpeg",
    apt: "ffmpeg",
    dnf: "ffmpeg",
    pacman: "ffmpeg",
    winget: "Gyan.FFmpeg",
    page: "https://ffmpeg.org/download.html",
};

const PYTHON: Package = Package {
    brew: "python",
    apt: "python3 python3-venv",
    dnf: "python3",
    pacman: "python",
    winget: "Python.Python.3.13",
    page: "https://www.python.org/downloads/",
};

const NODE: Package = Package {
    brew: "node",
    apt: "nodejs npm",
    dnf: "nodejs",
    pacman: "nodejs npm",
    winget: "OpenJS.NodeJS.LTS",
    page: "https://nodejs.org/en/download",
};

const JDK: Package = Package {
    brew: "--cask temurin@25",
    apt: "openjdk-25-jdk",
    dnf: "java-25-openjdk-devel",
    pacman: "jdk-openjdk",
    winget: "EclipseAdoptium.Temurin.25.JDK",
    page: "https://adoptium.net/temurin/releases/?version=25",
};

fn install(package: &Package) -> String {
    let on_path = |tool: &str| {
        std::env::var_os("PATH")
            .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(tool).is_file()))
    };
    [
        ("brew", "brew install", package.brew),
        ("apt-get", "sudo apt-get install -y", package.apt),
        ("dnf", "sudo dnf install -y", package.dnf),
        ("pacman", "sudo pacman -S --needed", package.pacman),
        ("winget.exe", "winget install", package.winget),
    ]
    .iter()
    .find(|(tool, _, _)| on_path(tool))
    .map_or_else(
        || format!("install it from {}", package.page),
        |(_, command, name)| format!("{command} {name}"),
    )
}

#[cfg(any(feature = "mesh", feature = "render"))]
fn pack() -> Check {
    let named = std::env::var_os("NUCLEATION_PACK").map(std::path::PathBuf::from);
    // Discovery stops at NUCLEATION_PACK when that is set.
    let found = match named {
        Some(_) => None,
        None => crate::commands::pack::discover_pack(),
    };
    judge_pack(named.as_deref(), found.as_deref())
}

#[cfg(not(any(feature = "mesh", feature = "render")))]
fn pack() -> Check {
    Check::ok("pack", "not needed: this build does not mesh or render")
}

#[cfg(any(feature = "mesh", feature = "render"))]
fn judge_pack(named: Option<&Path>, found: Option<&Path>) -> Check {
    const NAME: &str = "pack";
    const ANY_PACK: &str = "export NUCLEATION_PACK=/path/to/client.jar";
    if let Some(path) = named {
        let loaded = std::fs::read(path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                nucleation::meshing::ResourcePackSource::from_bytes(&bytes)
                    .map_err(|e| e.to_string())
            });
        return match loaded {
            Ok(_) => Check::ok(NAME, format!("NUCLEATION_PACK={}", path.display())),
            Err(why) => Check::problem(
                NAME,
                format!("NUCLEATION_PACK={}: {why}", path.display()),
                "unset NUCLEATION_PACK",
            ),
        };
    }
    match found {
        Some(jar) => Check::optional(
            NAME,
            format!(
                "`mesh` uses {}; `render` and `test --render` use built-in textures",
                jar.display()
            ),
            format!("export NUCLEATION_PACK={}", shell_quoted(jar)),
        ),
        None => Check::optional(
            NAME,
            "no resource pack or Minecraft client jar; models and renders use built-in textures",
            ANY_PACK,
        ),
    }
}

#[cfg(any(feature = "mesh", feature = "render"))]
fn shell_quoted(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

/// Room in this directory, where outputs land unless told otherwise.
fn disk() -> Check {
    judge_disk(free_bytes(Path::new(".")))
}

fn judge_disk(free: Option<u64>) -> Check {
    const NAME: &str = "disk";
    match free {
        None => Check::optional(
            NAME,
            "could not measure the free space here",
            "check it by hand before a long render",
        ),
        Some(free) => {
            let shown = format!("{:.1} GiB free here", free as f64 / GIB as f64);
            if free < DISK_FLOOR {
                Check::problem(
                    NAME,
                    format!("only {shown}; renders and worlds may not fit"),
                    "free up 1 GiB, or write to another disk with -o",
                )
            } else {
                Check::ok(NAME, shown)
            }
        }
    }
}

/// std cannot ask the filesystem, so ask the system's own tool.
fn free_bytes(dir: &Path) -> Option<u64> {
    if cfg!(windows) {
        let out = Command::new("powershell")
            .args(["-NoProfile", "-Command", "(Get-Item .).PSDrive.Free"])
            .current_dir(dir)
            .output()
            .ok()?;
        return String::from_utf8_lossy(&out.stdout).trim().parse().ok();
    }
    // -P keeps a filesystem on one line; -k is the unit BSD and GNU share.
    let out = Command::new("df").arg("-Pk").arg(dir).output().ok()?;
    parse_df(&String::from_utf8_lossy(&out.stdout))
}

fn parse_df(text: &str) -> Option<u64> {
    // The device may contain spaces, so count from the capacity column.
    let row: Vec<&str> = text.lines().nth(1)?.split_whitespace().collect();
    let capacity = row.iter().position(|word| {
        word.strip_suffix('%')
            .is_some_and(|n| n.parse::<u32>().is_ok())
    })?;
    let kib: u64 = row.get(capacity.checked_sub(1)?)?.parse().ok()?;
    Some(kib * 1024)
}

/// What `program --version` says, on whichever stream it says it.
fn version_of(program: impl AsRef<std::ffi::OsStr>, flag: &str) -> Option<String> {
    let out = Command::new(program)
        .arg(flag)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    // macOS and Windows ship stand-ins that only say where to get the tool.
    out.status.success().then(|| {
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        text
    })
}

/// The first version number in `text`, as written and as major and minor.
fn parse_version(text: &str) -> Option<(&str, (u32, u32))> {
    text.split_whitespace().find_map(|word| {
        let word = word.strip_prefix('v').unwrap_or(word);
        let mut parts = word.split(|c: char| !c.is_ascii_digit());
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
        Some((word, (major, minor)))
    })
}

/// A language runtime that no command needs; `uses` says what it does run.
fn judge_runtime(
    name: &'static str,
    said: Option<&str>,
    wanted: (u32, u32),
    uses: &str,
    fix: impl FnOnce() -> String,
) -> Check {
    let (major, minor) = wanted;
    let wanted_text = match minor {
        0 => major.to_string(),
        _ => format!("{major}.{minor}"),
    };
    match said.and_then(parse_version) {
        None => Check::optional(name, format!("not found; {wanted_text}+ {uses}"), fix()),
        Some((found, version)) if version < wanted => Check::optional(
            name,
            format!("{found} is too old; {wanted_text}+ {uses}"),
            fix(),
        ),
        Some((found, _)) => Check::ok(name, format!("{found}, {uses}")),
    }
}

/// The wheels are built for the stable ABI of 3.12; the firmware tools need
/// less.
fn python() -> Check {
    let said = version_of("python3", "--version").or_else(|| version_of("python", "--version"));
    judge_python(said.as_deref())
}

fn judge_python(said: Option<&str>) -> Check {
    let uses = "runs the Python SDK and the RISC-V firmware tools";
    judge_runtime("python", said, (3, 12), uses, || install(&PYTHON))
}

fn node() -> Check {
    judge_node(version_of("node", "--version").as_deref())
}

fn judge_node(said: Option<&str>) -> Check {
    let uses = "runs the npm SDK and Studio";
    judge_runtime("node", said, (18, 0), uses, || install(&NODE))
}

/// Asks the compiler, because the oracle builds its harness and a plain Java
/// runtime has none. JAVA_HOME wins, as it does for the oracle and Gradle.
fn java() -> Check {
    let home = std::env::var_os("JAVA_HOME").filter(|home| !home.is_empty());
    let javac = match &home {
        Some(home) => Path::new(home).join("bin").join("javac"),
        None => "javac".into(),
    };
    judge_java(version_of(javac, "-version").as_deref(), home.is_some())
}

fn judge_java(said: Option<&str>, from_home: bool) -> Check {
    let uses = "replays the oracle world in Minecraft 26.4.1";
    judge_runtime("java", said, (25, 0), uses, || {
        if from_home {
            "point JAVA_HOME at a JDK 25, or unset it to use the one on PATH".to_string()
        } else {
            install(&JDK)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_passes_its_self_test() {
        assert_eq!(simulator().status, Status::Ok, "{:?}", simulator());
    }

    #[test]
    fn whatever_is_not_ok_says_how_to_fix_it_in_one_line() {
        let checks = [
            jit(),
            broken_simulator("why"),
            judge_ffmpeg(None, None),
            judge_ffmpeg(Some("ffmpeg version 7.1 Copyright".into()), None),
            judge_disk(None),
            judge_disk(Some(5)),
            judge_python(None),
            judge_python(Some("Python 3.12.1")),
            judge_node(None),
            judge_java(None, false),
            judge_java(None, true),
            #[cfg(any(feature = "mesh", feature = "render"))]
            judge_pack(None, None),
            #[cfg(any(feature = "mesh", feature = "render"))]
            judge_pack(None, Some(Path::new("/a/client.jar"))),
            #[cfg(any(feature = "mesh", feature = "render"))]
            judge_pack(Some(Path::new("/no/such/pack.zip")), None),
        ];
        for check in checks {
            assert_eq!(check.fix.is_none(), check.status == Status::Ok, "{check:?}");
            if let Some(fix) = &check.fix {
                assert!(!fix.is_empty() && !fix.contains('\n'), "{check:?}");
            }
        }
    }

    #[test]
    fn an_ffmpeg_without_an_encoder_names_the_container_it_costs() {
        let version = || Some("ffmpeg version 7.1.1 Copyright (c)".to_string());
        let all = " V....D libx264  H.264\n V....D libvpx-vp9  VP9\n VFS... prores_ks  ProRes\n";
        let whole = judge_ffmpeg(version(), Some(all.to_string()));
        assert_eq!(whole.status, Status::Ok);
        assert!(whole.detail.starts_with("7.1.1"), "{whole:?}");
        // `libx264rgb` is not `libx264`.
        let partial = judge_ffmpeg(version(), Some(all.replace("libx264", "libx264rgb")));
        assert_eq!(partial.status, Status::Optional);
        assert_eq!(partial.detail, "7.1.1 cannot encode mp4 (libx264)");
    }

    #[cfg(any(feature = "mesh", feature = "render"))]
    #[test]
    fn a_pack_that_does_not_load_is_a_problem_and_a_found_jar_is_quoted() {
        let missing = judge_pack(Some(Path::new("/no/such/pack.zip")), None);
        assert_eq!(missing.status, Status::Problem);
        assert!(missing.detail.contains("/no/such/pack.zip"), "{missing:?}");

        let junk = std::env::temp_dir().join(format!("doctor-junk-{}.zip", std::process::id()));
        std::fs::write(&junk, b"not a zip").unwrap();
        let unreadable = judge_pack(Some(&junk), None);
        std::fs::remove_file(&junk).ok();
        assert_eq!(unreadable.status, Status::Problem, "{unreadable:?}");

        let jar = judge_pack(None, Some(Path::new("/Application Support/it's.jar")));
        assert_eq!(
            jar.fix.as_deref(),
            Some(r"export NUCLEATION_PACK='/Application Support/it'\''s.jar'")
        );
    }

    #[test]
    fn df_is_read_past_spaces_in_the_device_name() {
        let head = "Filesystem 1024-blocks Used Available Capacity Mounted on\n";
        for (row, kib) in [
            ("/dev/disk3s1 100 60 40 60% /", 40),
            ("map auto home 100 60 7 60% /System/My Disk", 7),
        ] {
            assert_eq!(parse_df(&format!("{head}{row}\n")), Some(kib * 1024));
        }
        assert_eq!(parse_df(head), None);
        assert_eq!(judge_disk(Some(DISK_FLOOR)).status, Status::Ok);
        assert_eq!(judge_disk(Some(DISK_FLOOR - 1)).status, Status::Problem);
    }

    #[test]
    fn versions_are_read_from_what_each_tool_prints() {
        for (said, version) in [
            ("Python 3.12.11\n", (3, 12)),
            ("v24.4.1\n", (24, 4)),
            ("javac 25\n", (25, 0)),
            ("javac 25-ea\n", (25, 0)),
            ("javac 1.8.0_292\n", (1, 8)),
        ] {
            assert_eq!(parse_version(said).map(|v| v.1), Some(version), "{said}");
        }
        assert_eq!(parse_version("no version here"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn a_missing_or_old_runtime_is_optional_and_says_what_wants_it() {
        let current = judge_python(Some("Python 3.12.0"));
        assert_eq!(current.status, Status::Ok);
        assert!(current.detail.starts_with("3.12.0, runs"), "{current:?}");
        // 3.9 is a smaller minor than 3.12, though not as text.
        let old = judge_python(Some("Python 3.9.6"));
        assert_eq!(old.status, Status::Optional);
        assert!(
            old.detail.starts_with("3.9.6 is too old; 3.12+ "),
            "{old:?}"
        );

        assert_eq!(judge_node(Some("v18.0.0")).status, Status::Ok);
        assert_eq!(judge_node(Some("v16.20.2")).status, Status::Optional);
        assert_eq!(judge_java(Some("javac 25.0.1"), false).status, Status::Ok);
        assert_eq!(
            judge_java(Some("javac 21.0.4"), false).status,
            Status::Optional
        );

        let missing = judge_java(None, false);
        assert!(missing.detail.starts_with("not found"), "{missing:?}");
        assert!(healthy(&[missing, old]));
        // Installing a JDK does not help while JAVA_HOME names another.
        assert!(judge_java(None, true).fix.unwrap().contains("JAVA_HOME"));
    }

    #[test]
    fn the_status_stands_in_brackets_in_the_text_and_bare_in_the_json() {
        let checks = [Check::ok("disk", "plenty"), judge_node(None)];
        let text = text(&checks);
        assert!(text.contains("  [ok]        disk  plenty\n"), "{text}");
        assert!(text.contains("  [optional]  node  not found"), "{text}");
        let json: serde_json::Value = serde_json::from_str(&as_json(&checks)).unwrap();
        assert_eq!(json["checks"][1]["status"], "optional");
    }

    #[test]
    fn only_a_problem_makes_the_report_unhealthy() {
        let ok = || Check::ok("disk", "plenty");
        let optional = || Check::optional("ffmpeg", "missing", "install it");
        let problem = || Check::problem("pack", "gone", "unset NUCLEATION_PACK");

        assert!(text(&[ok()]).ends_with("everything works\n"));
        assert!(healthy(&[ok(), optional()]));
        assert!(text(&[ok(), optional()]).contains("fix: install it\n"));
        assert!(text(&[optional(), problem()]).ends_with("1 problem\n"));

        let json: serde_json::Value = serde_json::from_str(&as_json(&[ok(), problem()])).unwrap();
        assert_eq!(json["ok"], false);
        assert_eq!(json["checks"][0]["fix"], serde_json::Value::Null);
        assert_eq!(json["checks"][1]["status"], "problem");
        assert_eq!(json["checks"][1]["fix"], "unset NUCLEATION_PACK");
    }
}
