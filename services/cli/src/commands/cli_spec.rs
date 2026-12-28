//! One table describing every subcommand and option.
//!
//! Three things read it, so they cannot disagree with each other: the
//! generated `--help`, the shell completions ([`super::completions`]), and the
//! "did you mean ...?" suggestions printed when a command line is rejected.
//!
//! The table never decides whether a command line is *valid*: each command
//! still parses its own arguments. It is consulted for help, and to explain a
//! rejection after the fact. An option missing here therefore keeps working;
//! it only goes unsuggested and uncompleted. The tests at the bottom read the
//! commands' own sources and fail when that happens.

/// What an option's value is, which decides how it completes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Free-form text; nothing useful to complete.
    Text,
    /// A path to a file (or, for a few options, a file or directory).
    File,
    /// A path to a directory.
    Dir,
    /// A whole number.
    Int,
    /// Any finite number.
    Number,
    /// One of a fixed set of words.
    OneOf(&'static [&'static str]),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Opt {
    /// Every spelling, short first.
    pub(crate) names: &'static [&'static str],
    /// Placeholder and kind of the value; `None` for a switch.
    pub(crate) value: Option<(&'static str, Kind)>,
    pub(crate) help: &'static str,
    /// May be given more than once.
    pub(crate) repeats: bool,
}

/// What the bare (non-option) arguments are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Positional {
    None,
    Files,
    /// A fixed word first, then files.
    WordThenFiles(&'static [&'static str]),
    /// A fixed word and nothing else.
    Word(&'static [&'static str]),
    /// The name of a subcommand.
    Command,
    /// Free-form text.
    Text,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Command {
    pub(crate) name: &'static str,
    pub(crate) summary: &'static str,
    /// Everything after `nucleation <name>` in the usage line.
    pub(crate) usage: &'static str,
    pub(crate) positional: Positional,
    pub(crate) options: &'static [Opt],
    /// What a complete command line needs, said when one was incomplete.
    pub(crate) needs: &'static str,
    pub(crate) examples: &'static [&'static str],
    /// The command prints its own `--help` and names unknown options itself.
    pub(crate) own_help: bool,
}

const fn switch(names: &'static [&'static str], help: &'static str) -> Opt {
    Opt {
        names,
        value: None,
        help,
        repeats: false,
    }
}

const fn opt(
    names: &'static [&'static str],
    meta: &'static str,
    kind: Kind,
    help: &'static str,
) -> Opt {
    Opt {
        names,
        value: Some((meta, kind)),
        help,
        repeats: false,
    }
}

const fn many(
    names: &'static [&'static str],
    meta: &'static str,
    kind: Kind,
    help: &'static str,
) -> Opt {
    Opt {
        names,
        value: Some((meta, kind)),
        help,
        repeats: true,
    }
}

const EXPORT_FORMATS: Kind = Kind::OneOf(&[
    "litematic",
    "schematic",
    "mcstructure",
    "snapshot",
    "structure_nbt",
    "structure_snbt",
    "world",
]);
const SETTLE: Kind = Kind::OneOf(&["placement", "quiet", "in-world"]);
const LAB_PRESETS: Kind = Kind::OneOf(&["door", "storage"]);
const CHECKS_HELP: &str = "comma-separated checks to run instead of a preset";
const PACK_HELP: &str = "resource pack to texture with";
const JSON: Opt = switch(&["--json"], "print one JSON document instead of text");

/// Every subcommand, in the order help lists them.
pub(crate) const COMMANDS: &[Command] = &[
    Command {
        name: "init",
        summary: "scaffold a self-testing schematic you can run right away",
        usage: "<name> [--template TEMPLATE] [--force]",
        positional: Positional::Text,
        options: &[
            opt(
                &["--template"],
                "TEMPLATE",
                Kind::OneOf(&["redstone", "slimestone", "circuit"]),
                "what to start from (default redstone)",
            ),
            switch(&["--force"], "overwrite files that already exist"),
        ],
        needs: "a name for the new build",
        examples: &[
            "nucleation init my-lamp && nucleation test my-lamp",
            "nucleation init my-flyer --template slimestone",
            "nucleation init my-adder --template circuit",
        ],
        own_help: false,
    },
    Command {
        name: "test",
        summary: "run schematic-embedded and sidecar test suites",
        usage: "[options] <path>...",
        positional: Positional::Files,
        options: &[
            many(
                &["--path"],
                "PATH",
                Kind::File,
                "file or directory to test, same as a bare path",
            ),
            opt(
                &["--filter"],
                "TEXT",
                Kind::Text,
                "only run files whose path contains TEXT",
            ),
            opt(
                &["--specs"],
                "DIR",
                Kind::Dir,
                "look for <stem>.test.json specs under DIR",
            ),
            JSON,
            switch(&["--tui"], "watch the run in a full-screen terminal"),
            opt(
                &["--trace-window"],
                "N",
                Kind::Int,
                "ticks of context around a failure (default 2)",
            ),
            opt(
                &["--mc-version", "--data-version"],
                "VER",
                Kind::Text,
                "Minecraft version or data version to simulate (default: latest)",
            ),
            opt(
                &["--render"],
                "DIR",
                Kind::Dir,
                "render every case into DIR",
            ),
            opt(
                &["--render-failures"],
                "DIR",
                Kind::Dir,
                "render only the failing cases into DIR",
            ),
            opt(
                &["--render-format"],
                "FORMAT",
                Kind::OneOf(&["gif", "mp4", "webm", "mov", "png"]),
                "file type of the renders (default gif)",
            ),
            opt(&["--pack"], "PACK.zip", Kind::File, PACK_HELP),
            opt(&["--width"], "PX", Kind::Int, "render width (default 960)"),
            opt(
                &["--height"],
                "PX",
                Kind::Int,
                "render height (default 720)",
            ),
            opt(&["--yaw"], "DEG", Kind::Number, "camera yaw"),
            opt(&["--pitch"], "DEG", Kind::Number, "camera pitch"),
            opt(&["--zoom"], "FACTOR", Kind::Number, "camera zoom"),
            switch(&["--tight"], "frame the build tightly (default)"),
            switch(&["--sphere-fit"], "frame the build's bounding sphere"),
            many(
                &["--camera"],
                "TICK:YAW,PITCH,ZOOM[,X,Y,Z]",
                Kind::Text,
                "camera keyframe; repeat to animate",
            ),
            opt(
                &["--fps"],
                "N",
                Kind::Number,
                "frames per second (default 20)",
            ),
            opt(
                &["--tick-ms"],
                "MS",
                Kind::Number,
                "how long one tick plays for (default 50)",
            ),
            opt(
                &["--speed"],
                "FACTOR",
                Kind::Number,
                "playback speed (default 1)",
            ),
            opt(
                &["--hold-start-ms"],
                "MS",
                Kind::Int,
                "pause on the first frame (default 250)",
            ),
            opt(
                &["--hold-end-ms"],
                "MS",
                Kind::Int,
                "pause on the last frame (default 750)",
            ),
            switch(&["--overlay"], "draw the tick counter"),
            switch(&["--transparent"], "render on a transparent background"),
            opt(
                &["--poster-tick"],
                "T",
                Kind::Number,
                "tick a png render shows (default the last)",
            ),
            opt(
                &["--ffmpeg"],
                "PATH",
                Kind::File,
                "ffmpeg binary for mp4, webm and mov",
            ),
        ],
        needs: "at least one file or directory (`.` for this one, `-` to read a list from stdin)",
        examples: &[
            "nucleation test .",
            "nucleation test builds --filter door --json",
            "nucleation test builds --render-failures out --render-format mp4",
            "find . -name '*.litematic' | nucleation test -",
        ],
        own_help: false,
    },
    Command {
        name: "port",
        summary: "convert .snbt structures or oracle worlds to self-contained tests",
        usage: "[options] <path>... --out DIR",
        positional: Positional::Files,
        options: &[
            opt(
                &["--out"],
                "DIR",
                Kind::Dir,
                "where the converted files go (required)",
            ),
            opt(
                &["--format"],
                "FORMAT",
                Kind::OneOf(&["litematic", "schem"]),
                "file type to write (default litematic)",
            ),
            many(
                &["--path"],
                "PATH",
                Kind::File,
                "file, directory or world, same as a bare path",
            ),
            opt(
                &["--specs"],
                "DIR",
                Kind::Dir,
                "look for <stem>.test.json specs under DIR",
            ),
            opt(
                &["--filter"],
                "TEXT",
                Kind::Text,
                "only convert sources whose name contains TEXT",
            ),
            opt(
                &["--max-ticks"],
                "N",
                Kind::Int,
                "horizon for synthesized tests (default 400)",
            ),
        ],
        needs: "at least one path, and `--out DIR`",
        examples: &["nucleation port structures --out tests --format schem"],
        own_help: false,
    },
    Command {
        name: "inspect",
        summary: "view a schematic (TUI on a terminal, text otherwise)",
        usage: "<file|-> [--json]",
        positional: Positional::Files,
        options: &[JSON],
        needs: "a schematic file (or `-` for stdin)",
        examples: &["nucleation inspect door.litematic"],
        own_help: false,
    },
    Command {
        name: "info",
        summary: "print one file's overview",
        usage: "<file|-> [--json]",
        positional: Positional::Files,
        options: &[JSON],
        needs: "a schematic file (or `-` for stdin)",
        examples: &["nucleation info door.litematic --json"],
        own_help: false,
    },
    Command {
        name: "convert",
        summary: "re-encode a schematic in another format",
        usage: "<in|-> -o <out|-> [options]",
        positional: Positional::Files,
        options: &[
            opt(
                &["-o", "--out"],
                "FILE",
                Kind::File,
                "output file, or `-` for stdout (required)",
            ),
            opt(
                &["--to"],
                "FORMAT",
                EXPORT_FORMATS,
                "output format (default: from the extension)",
            ),
            opt(
                &["--format-version"],
                "V",
                Kind::Text,
                "version of the output format",
            ),
            opt(
                &["--mc-version", "--data-version"],
                "VER",
                Kind::Text,
                "target Minecraft version or data version (default: latest)",
            ),
        ],
        needs: "an input file and `-o OUTPUT`",
        examples: &["nucleation convert door.schem -o door.litematic"],
        own_help: false,
    },
    Command {
        name: "diff",
        summary: "compare two builds",
        usage: "<a> <b> [options]",
        positional: Positional::Files,
        options: &[
            opt(
                &["--preset"],
                "NAME",
                Kind::Text,
                "how strictly to compare (default exact)",
            ),
            JSON,
        ],
        needs: "exactly two files",
        examples: &["nucleation diff before.schem after.schem"],
        own_help: false,
    },
    Command {
        name: "render",
        summary: "render an image or a video",
        usage: "<file|-> -o <out.png|gif|mp4|webm|mov> [options]",
        positional: Positional::Files,
        options: &[
            opt(
                &["-o", "--out"],
                "FILE",
                Kind::File,
                "output image or video (required)",
            ),
            opt(&["--pack"], "PACK.zip", Kind::File, PACK_HELP),
            opt(&["--width"], "PX", Kind::Int, "output width"),
            opt(&["--height"], "PX", Kind::Int, "output height"),
            opt(&["--yaw"], "DEG", Kind::Number, "camera yaw"),
            opt(&["--pitch"], "DEG", Kind::Number, "camera pitch"),
            opt(&["--zoom"], "FACTOR", Kind::Number, "camera zoom"),
            switch(&["--tight"], "frame the build tightly"),
            switch(&["--transparent"], "render on a transparent background"),
            opt(
                &["--ticks"],
                "N",
                Kind::Int,
                "ticks to simulate (default 100)",
            ),
            opt(
                &["--tick-ms"],
                "MS",
                Kind::Number,
                "how long one tick plays for (default 50)",
            ),
            opt(
                &["--fps"],
                "N",
                Kind::Number,
                "frames per second (default 60)",
            ),
            opt(
                &["--speed"],
                "FACTOR",
                Kind::Number,
                "playback speed (default 1)",
            ),
            opt(
                &["--hold-start-ms"],
                "MS",
                Kind::Int,
                "pause on the first frame",
            ),
            opt(
                &["--hold-end-ms"],
                "MS",
                Kind::Int,
                "pause on the last frame",
            ),
            switch(&["--overlay"], "draw the tick counter"),
            opt(
                &["--poster-tick"],
                "T",
                Kind::Number,
                "tick a png output shows",
            ),
            opt(
                &["--warmup"],
                "N",
                Kind::Int,
                "ticks to run before recording",
            ),
            opt(
                &["--aperture"],
                "X,Y,Z:X,Y,Z",
                Kind::Text,
                "door opening to watch",
            ),
            opt(
                &["--clear-ticks"],
                "N",
                Kind::Int,
                "ticks the opening must stay clear",
            ),
            opt(&["--seed"], "N", Kind::Int, "random seed"),
            opt(
                &["--origin"],
                "X,Y,Z",
                Kind::Text,
                "world position of the build",
            ),
            opt(
                &["--settle"],
                "MODE",
                SETTLE,
                "how the build settles before tick 0",
            ),
            many(&["--use"], "TICK:X,Y,Z", Kind::Text, "right-click a block"),
            many(&["--break"], "TICK:X,Y,Z", Kind::Text, "break a block"),
            many(
                &["--place"],
                "TICK:X,Y,Z=STATE",
                Kind::Text,
                "place a block",
            ),
            many(
                &["--camera"],
                "TICK:YAW,PITCH,ZOOM[,X,Y,Z]",
                Kind::Text,
                "camera keyframe; repeat to animate",
            ),
            opt(
                &["--ffmpeg"],
                "PATH",
                Kind::File,
                "ffmpeg binary for mp4, webm and mov",
            ),
            opt(&["--report"], "FILE", Kind::File, "write a JSON report"),
        ],
        needs: "an input file and `-o OUTPUT`",
        examples: &["nucleation render door.litematic -o door.mp4 --use 10:0,1,0"],
        own_help: true,
    },
    Command {
        name: "mesh",
        summary: "export a 3D model",
        usage: "<file|-> [-o out.glb|out.usdz] [options]",
        positional: Positional::Files,
        options: &[
            opt(
                &["-o", "--out"],
                "FILE",
                Kind::File,
                "output model (default: <file>.glb)",
            ),
            opt(
                &["--to"],
                "FORMAT",
                Kind::OneOf(&["glb", "usdz"]),
                "model format",
            ),
            opt(&["--pack"], "PACK.zip", Kind::File, PACK_HELP),
        ],
        needs: "a schematic file (or `-` for stdin)",
        examples: &["nucleation mesh door.litematic -o door.usdz"],
        own_help: false,
    },
    Command {
        name: "animate",
        summary: "export a simulated run as an animated 3D model",
        usage: "<file.snbt|-> [options]",
        positional: Positional::Files,
        options: &[
            opt(
                &["-o", "--out"],
                "FILE",
                Kind::File,
                "output model (default: <file>.animated.glb)",
            ),
            opt(
                &["--to"],
                "FORMAT",
                Kind::OneOf(&["glb", "usdz"]),
                "model format",
            ),
            opt(&["--pack"], "PACK.zip", Kind::File, PACK_HELP),
            opt(
                &["--ticks"],
                "N",
                Kind::Int,
                "ticks to simulate (default 100)",
            ),
            opt(
                &["--tick-ms"],
                "MS",
                Kind::Number,
                "how long one tick plays for (default 50)",
            ),
            opt(
                &["--settle"],
                "MODE",
                SETTLE,
                "how the build settles before tick 0",
            ),
            opt(
                &["--range"],
                "START..END",
                Kind::Text,
                "only export these ticks",
            ),
            opt(
                &["--between-actions"],
                "N",
                Kind::Int,
                "only export from action N (from 0) to the next",
            ),
            opt(
                &["--cycle"],
                "KIND",
                Kind::OneOf(&["exact", "translated"]),
                "only export one repeating cycle",
            ),
            many(&["--use"], "TICK:X,Y,Z", Kind::Text, "right-click a block"),
            many(
                &["--place"],
                "TICK:X,Y,Z=STATE",
                Kind::Text,
                "place a block",
            ),
            many(&["--break"], "TICK:X,Y,Z", Kind::Text, "break a block"),
            opt(
                &["--timeline-json"],
                "FILE",
                Kind::File,
                "also write the recorded timeline",
            ),
        ],
        needs: "a structure file (or `-` for stdin)",
        examples: &["nucleation animate door.snbt --ticks 40 --use 1:0,1,0 -o door.glb"],
        own_help: false,
    },
    Command {
        name: "scene",
        summary: "build or edit a schematic from the command line",
        usage: "[file|-] --set X,Y,Z=STATE... -o <out>",
        positional: Positional::Files,
        options: &[
            opt(
                &["-o", "--out"],
                "FILE",
                Kind::File,
                "output file, or `-` for stdout (required)",
            ),
            opt(
                &["--to"],
                "FORMAT",
                EXPORT_FORMATS,
                "output format (default: from the extension)",
            ),
            many(&["--set"], "X,Y,Z=STATE", Kind::Text, "place one block"),
            many(&["--sphere"], "X,Y,Z", Kind::Text, "place a sphere"),
            many(&["--cuboid"], "X,Y,Z:X,Y,Z", Kind::Text, "fill a box"),
            many(
                &["--curve"],
                "EXPR",
                Kind::Text,
                "sweep the brush along a jq curve",
            ),
            opt(
                &["--block"],
                "STATE",
                Kind::Text,
                "block the shapes are made of",
            ),
            opt(
                &["--radius"],
                "R",
                Kind::Number,
                "radius of spheres and curves",
            ),
            opt(&["--steps"], "N", Kind::Int, "samples along a curve"),
            opt(&["--name"], "NAME", Kind::Text, "name stored in the file"),
            opt(
                &["--mc-version", "--data-version"],
                "VER",
                Kind::Text,
                "Minecraft version or data version to stamp (default: latest)",
            ),
        ],
        needs: "`-o OUTPUT`",
        examples: &["nucleation scene --set 0,0,0=minecraft:stone -o one.litematic"],
        own_help: true,
    },
    Command {
        name: "query",
        summary: "stream entities or block entities as JSON Lines",
        usage: "entities|block-entities <file|-> [options]",
        positional: Positional::WordThenFiles(&["entities", "block-entities"]),
        options: &[
            opt(&["--id"], "ID", Kind::Text, "only records with this id"),
            switch(&["--nbt"], "include the full NBT"),
            opt(&["--limit"], "N", Kind::Int, "stop after N records"),
        ],
        needs: "`entities` or `block-entities`, then a file",
        examples: &["nucleation query block-entities base.schem --id minecraft:chest --nbt"],
        own_help: true,
    },
    Command {
        name: "door-stats",
        summary: "measure a two-use door cycle",
        usage: "<file|-> [options]",
        positional: Positional::Files,
        options: &[
            switch(&["--list-inputs"], "list the controls that can be used"),
            JSON,
            switch(&["--tui"], "explore the timeline in a full-screen terminal"),
            switch(&["--no-color"], "disable color"),
            opt(&["--input"], "X,Y,Z", Kind::Text, "control to use"),
            opt(
                &["--origin"],
                "X,Y,Z",
                Kind::Text,
                "world position of the build",
            ),
            opt(
                &["--aperture"],
                "X,Y,Z:X,Y,Z",
                Kind::Text,
                "passage to watch",
            ),
            opt(&["--size"], "WxH", Kind::Text, "panel size"),
            opt(
                &["--plane"],
                "PLANE",
                Kind::OneOf(&["xy", "yz", "xz"]),
                "panel orientation",
            ),
            opt(
                &["--corner"],
                "X,Y,Z",
                Kind::Text,
                "minimum corner of the panel",
            ),
            opt(&["--center"], "X,Y,Z", Kind::Text, "centre of the panel"),
            opt(
                &["--near"],
                "X,Y,Z",
                Kind::Text,
                "pick the panel nearest this cell",
            ),
            opt(&["--candidate"], "N", Kind::Int, "pick a numbered panel"),
            opt(
                &["--preview"],
                "PNG",
                Kind::File,
                "draw the opening and the input",
            ),
            switch(&["--preview-only"], "save the preview and stop"),
            opt(&["--record"], "MP4", Kind::File, "record both uses"),
            switch(&["--frequency"], "find the fastest repeated cycle"),
            opt(
                &["--cycles"],
                "N",
                Kind::Int,
                "cycles each schedule must survive (default 8)",
            ),
            opt(
                &["--max-dwell"],
                "N",
                Kind::Int,
                "longest wait to try (default 80)",
            ),
            opt(
                &["--timeline"],
                "FILE",
                Kind::File,
                "save per-tick JSON Lines",
            ),
            opt(
                &["--ticks"],
                "N",
                Kind::Int,
                "ticks to observe after each use (default 160)",
            ),
            opt(
                &["--warmup"],
                "N",
                Kind::Int,
                "ticks before measuring (default 10)",
            ),
        ],
        needs: "a schematic file (or `-` for stdin)",
        examples: &["nucleation door-stats door.litematic --tui"],
        own_help: true,
    },
    Command {
        name: "evolve",
        summary: "optimize a circuit's timing across CPU cores",
        usage: "<file> [options]",
        positional: Positional::Files,
        options: &[
            opt(&["-o", "--out"], "FILE", Kind::File, "write the best build"),
            opt(
                &["--to"],
                "FORMAT",
                EXPORT_FORMATS,
                "output format when writing to stdout",
            ),
            opt(
                &["--generations"],
                "N",
                Kind::Int,
                "generations to run (default 20)",
            ),
            opt(
                &["--population"],
                "N",
                Kind::Int,
                "candidates per generation (default 48)",
            ),
            opt(
                &["--elitism"],
                "N",
                Kind::Int,
                "best candidates kept each time (default 4)",
            ),
            opt(&["--seed"], "N", Kind::Int, "seed for the search"),
            switch(&["--comparators"], "also tune comparator modes"),
            switch(&["--fast-wire"], "collapse wire networks while searching"),
            opt(
                &["--seeds"],
                "N",
                Kind::Int,
                "seeds each candidate must pass (default 1)",
            ),
            opt(
                &["--preset"],
                "NAME",
                LAB_PRESETS,
                "checks to run (default door)",
            ),
            opt(&["--checks"], "LIST", Kind::Text, CHECKS_HELP),
            opt(&["--input"], "X,Y,Z", Kind::Text, "control to use"),
            switch(&["--no-input"], "run without using a control"),
            opt(&["--uses"], "N", Kind::Int, "times to use the control"),
            opt(
                &["--dwell"],
                "N",
                Kind::Int,
                "ticks between uses (default 40)",
            ),
            opt(
                &["--warmup"],
                "N",
                Kind::Int,
                "ticks before measuring (default 10)",
            ),
            opt(
                &["--ticks"],
                "N",
                Kind::Int,
                "ticks to settle after the last use (default 160)",
            ),
            opt(
                &["--origin"],
                "X,Y,Z",
                Kind::Text,
                "world position of the build",
            ),
            opt(
                &["--threads"],
                "N",
                Kind::Int,
                "worker threads (default: every core)",
            ),
            JSON,
        ],
        needs: "a schematic file",
        examples: &["nucleation evolve door.litematic -o faster.litematic"],
        own_help: true,
    },
    Command {
        name: "fuzz",
        summary: "try many seeds, world positions and timings",
        usage: "<file> [options]",
        positional: Positional::Files,
        options: &[
            opt(
                &["--seeds"],
                "N",
                Kind::Int,
                "seeds to try (default 100, 0 for none)",
            ),
            opt(&["--seed-start"], "N", Kind::Int, "first seed (default 0)"),
            opt(
                &["--origins"],
                "WxHxL",
                Kind::Text,
                "grid of world positions to try",
            ),
            opt(
                &["--spam-clicks"],
                "LIST",
                Kind::Text,
                "comma-separated mid-stroke delays",
            ),
            opt(
                &["--preset"],
                "NAME",
                LAB_PRESETS,
                "checks to run (default door)",
            ),
            opt(&["--checks"], "LIST", Kind::Text, CHECKS_HELP),
            opt(&["--input"], "X,Y,Z", Kind::Text, "control to use"),
            switch(&["--no-input"], "run without using a control"),
            opt(&["--uses"], "N", Kind::Int, "times to use the control"),
            opt(
                &["--dwell"],
                "N",
                Kind::Int,
                "ticks between uses (default 40)",
            ),
            opt(
                &["--warmup"],
                "N",
                Kind::Int,
                "ticks before measuring (default 10)",
            ),
            opt(
                &["--ticks"],
                "N",
                Kind::Int,
                "ticks to settle after the last use (default 160)",
            ),
            opt(
                &["--origin"],
                "X,Y,Z",
                Kind::Text,
                "world position of the build",
            ),
            opt(
                &["--threads"],
                "N",
                Kind::Int,
                "worker threads (default: every core)",
            ),
            switch(&["--stop-first"], "stop at the first failure"),
            opt(
                &["--save-failure"],
                "FILE",
                Kind::File,
                "save the first failure for `replay`",
            ),
            JSON,
        ],
        needs: "a schematic file",
        examples: &["nucleation fuzz door.litematic --seeds 500 --save-failure bad.json"],
        own_help: true,
    },
    Command {
        name: "replay",
        summary: "replay a failure saved by `fuzz`",
        usage: "<scenario.json> [options]",
        positional: Positional::Files,
        options: &[
            opt(
                &["--schematic"],
                "FILE",
                Kind::File,
                "use this build instead of the saved path",
            ),
            opt(
                &["--preset"],
                "NAME",
                LAB_PRESETS,
                "checks to run (default storage)",
            ),
            opt(&["--checks"], "LIST", Kind::Text, CHECKS_HELP),
            JSON,
        ],
        needs: "a scenario JSON file",
        examples: &["nucleation replay bad.json"],
        own_help: true,
    },
    Command {
        name: "sdf",
        summary: "turn a formula or a shape graph into blocks",
        usage: "<expr>|--expr EXPR|--graph FILE [-o out.schem] [options]",
        positional: Positional::Text,
        options: &[
            opt(
                &["-e", "--expr"],
                "EXPR",
                Kind::Text,
                "signed distance formula",
            ),
            opt(
                &["--expr-file"],
                "FILE",
                Kind::File,
                "read the formula from a file",
            ),
            opt(&["-g", "--graph"], "FILE", Kind::File, "JSON shape graph"),
            opt(
                &["-b", "--bounds"],
                "X,Y,Z,X,Y,Z",
                Kind::Text,
                "box to sample",
            ),
            opt(&["--block"], "STATE", Kind::Text, "block to build with"),
            opt(&["--palette"], "LIST", Kind::Text, "blocks to pick from"),
            opt(&["--name"], "NAME", Kind::Text, "name stored in the file"),
            opt(
                &["-o", "--out"],
                "FILE",
                Kind::File,
                "output file (default sdf.schem)",
            ),
            opt(
                &["--to"],
                "FORMAT",
                EXPORT_FORMATS,
                "output format (default: from the extension)",
            ),
        ],
        needs: "one formula or one graph",
        examples: &["nucleation sdf --expr 'sphere(p, 8)' -o ball.schem"],
        own_help: false,
    },
    Command {
        name: "worldgen",
        summary: "generate terrain into a world folder",
        usage: "-o <world> [options]",
        positional: Positional::None,
        options: &[
            opt(
                &["-o", "--out"],
                "DIR",
                Kind::Dir,
                "world folder to write (required)",
            ),
            opt(
                &["--preset"],
                "NAME",
                Kind::OneOf(&["archipelago", "karst"]),
                "terrain to generate (default archipelago)",
            ),
            opt(
                &["-e", "--expr"],
                "EXPR",
                Kind::Text,
                "formula to use instead of a preset",
            ),
            opt(
                &["--chunks"],
                "X,Z,X,Z",
                Kind::Text,
                "chunks to generate (default -1,-1,1,1)",
            ),
            opt(
                &["--y-range"],
                "MIN,MAX",
                Kind::Text,
                "height range (default -16,32)",
            ),
        ],
        needs: "`-o WORLD`",
        examples: &["nucleation worldgen --preset karst --chunks -4,-4,4,4 -o world"],
        own_help: false,
    },
    Command {
        name: "flow",
        summary: "run, inspect or pack a Flow graph",
        usage: "[run|inspect|pack] <file.flow|file.json|-> [options]",
        positional: Positional::WordThenFiles(&["run", "inspect", "pack"]),
        options: &[
            many(&["-i", "--input"], "KEY=VALUE", Kind::Text, "set an input"),
            many(
                &["--input-file"],
                "KEY=FILE",
                Kind::File,
                "load an input from a file",
            ),
            opt(&["-o", "--out"], "FILE", Kind::File, "write the output"),
            opt(
                &["--output-key"],
                "NAME",
                Kind::Text,
                "which output to write",
            ),
            opt(&["--out-dir"], "DIR", Kind::Dir, "write every output"),
            opt(
                &["-f", "--to", "--format"],
                "FORMAT",
                Kind::OneOf(&[
                    "schem",
                    "litematic",
                    "mcstructure",
                    "snapshot",
                    "png",
                    "mcfunction",
                    "json",
                    "txt",
                    "zip",
                ]),
                "output format",
            ),
            opt(&["--pack"], "PACK.zip", Kind::File, PACK_HELP),
            switch(&["--trace"], "include per-node timings"),
            JSON,
            opt(
                &["--timeout"],
                "MS",
                Kind::Int,
                "time limit (default 30000)",
            ),
            opt(&["--runtime"], "FILE", Kind::File, "path to flow-cli.mjs"),
            opt(
                &["--nucleation"],
                "FILE",
                Kind::File,
                "path to the nucleation ES module",
            ),
        ],
        needs: "a flow file (or `-` for stdin)",
        examples: &["nucleation flow tower.flow -i height=10 -o tower.schem"],
        own_help: true,
    },
    Command {
        name: "mcp",
        summary: "serve the toolkit to an AI assistant over MCP",
        usage: "[--http HOST:PORT] [options]",
        positional: Positional::None,
        options: &[
            opt(
                &["--http"],
                "HOST:PORT",
                Kind::Text,
                "serve over HTTP instead of stdio",
            ),
            opt(
                &["--exposure"],
                "MODE",
                Kind::OneOf(&["compact", "flat"]),
                "how the tools are listed",
            ),
            opt(
                &["--toolsets"],
                "LIST",
                Kind::Text,
                "comma-separated domains to load at once",
            ),
            opt(&["--ui-dir"], "DIR", Kind::Dir, "Studio UI to serve"),
            opt(&["--pack"], "PACK.zip", Kind::File, PACK_HELP),
            opt(
                &["--work-dir", "--state-dir"],
                "DIR",
                Kind::Dir,
                "where sessions are kept",
            ),
            switch(&["--ephemeral"], "keep nothing on disk"),
        ],
        needs: "a build with `--features mcp`",
        examples: &["nucleation mcp --http 127.0.0.1:8787"],
        own_help: true,
    },
    Command {
        name: "doctor",
        summary: "check what the commands and SDKs need, and how to fix it",
        usage: "[--json]",
        positional: Positional::None,
        options: &[JSON],
        needs: "no arguments, or `--json`",
        examples: &["nucleation doctor", "nucleation doctor --json | jq .ok"],
        own_help: false,
    },
    Command {
        name: "completions",
        summary: "print a shell completion script",
        usage: "bash|zsh|fish",
        positional: Positional::Word(&["bash", "zsh", "fish"]),
        options: &[],
        needs: "a shell: bash, zsh or fish",
        examples: &[
            "eval \"$(nucleation completions bash)\"        # in ~/.bashrc",
            "source <(nucleation completions zsh)         # in ~/.zshrc, after compinit",
            "nucleation completions fish > ~/.config/fish/completions/nucleation.fish",
        ],
        own_help: false,
    },
    Command {
        name: "man",
        summary: "open the manual",
        usage: "[--install]",
        positional: Positional::None,
        options: &[switch(&["--install"], "put the page on the man path")],
        needs: "no arguments, or `--install`",
        examples: &["nucleation man --install"],
        own_help: false,
    },
    Command {
        name: "help",
        summary: "explain a command",
        usage: "[command]",
        positional: Positional::Command,
        options: &[],
        needs: "a command name",
        examples: &["nucleation help test"],
        own_help: false,
    },
];

pub(crate) fn find(name: &str) -> Option<&'static Command> {
    // `run` is the quiet alias `main` keeps for `test`.
    let name = if name == "run" { "test" } else { name };
    COMMANDS.iter().find(|c| c.name == name)
}

impl Command {
    pub(crate) fn option(&self, name: &str) -> Option<&'static Opt> {
        self.options.iter().find(|o| o.names.contains(&name))
    }

    pub(crate) fn usage_line(&self) -> String {
        format!("usage: nucleation {} {}", self.name, self.usage)
    }

    /// The generated `--help` page.
    pub(crate) fn help(&self) -> String {
        let mut out = format!(
            "nucleation {}: {}\n\n{}\n",
            self.name,
            self.summary,
            self.usage_line()
        );
        if !self.options.is_empty() {
            out.push_str("\noptions:\n");
            let left: Vec<String> = self.options.iter().map(Opt::signature).collect();
            // Long signatures get a line of their own instead of pushing every
            // description to the right.
            let width = left
                .iter()
                .map(String::len)
                .filter(|n| *n <= 26)
                .max()
                .unwrap_or(0);
            for (signature, option) in left.iter().zip(self.options) {
                if signature.len() > width {
                    out.push_str(&format!(
                        "  {signature}\n  {:width$}  {}\n",
                        "", option.help
                    ));
                } else {
                    out.push_str(&format!("  {signature:width$}  {}\n", option.help));
                }
            }
        }
        if !self.examples.is_empty() {
            out.push_str("\nexamples:\n");
            for example in self.examples {
                out.push_str(&format!("  {example}\n"));
            }
        }
        out
    }
}

impl Opt {
    fn signature(&self) -> String {
        let names = self.names.join(", ");
        // Line long-only options up with the ones that have a short form.
        let names = if self.names[0].starts_with("--") {
            format!("    {names}")
        } else {
            names
        };
        match self.value {
            Some((meta, _)) => format!("{names} {meta}"),
            None => names,
        }
    }
}

/// The `nucleation --help` page.
pub(crate) fn overview() -> String {
    let mut out = String::from(
        "nucleation: inspect, test, convert and render Minecraft schematics\n\n\
         usage: nucleation <command> [options]\n\n\
         new here?\n\
         \x20 nucleation init my-lamp && nucleation test my-lamp\n\n\
         commands:\n",
    );
    let width = COMMANDS.iter().map(|c| c.name.len()).max().unwrap_or(0);
    for command in COMMANDS {
        out.push_str(&format!("  {:width$}  {}\n", command.name, command.summary));
    }
    out.push_str(
        "\n`nucleation help <command>` lists a command's options. With no command, a\n\
         terminal opens the file browser.\n\n\
         `-` is stdin or stdout wherever a file is named: file bytes go to stdout and\n\
         status goes to stderr. `test -` reads a list of paths from stdin.\n",
    );
    out
}

/// Split `--option=value` into the two arguments the commands expect, for
/// options known to take a value. Anything else passes through untouched, and
/// an argument that is itself some option's value is never split.
pub(crate) fn normalize(args: impl Iterator<Item = String>) -> Vec<String> {
    let mut args = args;
    let mut out: Vec<String> = Vec::new();
    let Some(name) = args.next() else { return out };
    let command = find(&name);
    out.push(name);
    let Some(command) = command else {
        out.extend(args);
        return out;
    };
    while let Some(arg) = args.next() {
        if let Some((option, value)) = arg.split_once('=') {
            if option.starts_with("--") && command.option(option).is_some_and(|o| o.value.is_some())
            {
                out.push(option.to_string());
                out.push(value.to_string());
                continue;
            }
        }
        let takes_value = command.option(&arg).is_some_and(|o| o.value.is_some());
        out.push(arg);
        if takes_value {
            out.extend(args.next());
        }
    }
    out
}

/// Whether `args` (after the command name) ask for help, as opposed to
/// passing `-h` as some option's value.
pub(crate) fn wants_help(command: &Command, args: &[String]) -> bool {
    walk(command, args).any(|item| matches!(item, Item::Unknown("--help" | "-h")))
}

enum Item<'a> {
    /// An option with a value (or a switch, whose value is empty).
    Known(&'static Opt, &'a str, Option<&'a str>),
    /// Starts with a dash and is not in the table.
    Unknown(&'a str),
    Bare,
}

fn walk<'a>(command: &'a Command, args: &'a [String]) -> impl Iterator<Item = Item<'a>> {
    let mut args = args.iter();
    std::iter::from_fn(move || {
        let arg = args.next()?.as_str();
        Some(match command.option(arg) {
            Some(option) if option.value.is_some() => {
                Item::Known(option, arg, args.next().map(String::as_str))
            }
            Some(option) => Item::Known(option, arg, Some("")),
            None if arg.starts_with('-') && arg != "-" => Item::Unknown(arg),
            None => Item::Bare,
        })
    })
}

/// The first unknown option, with a suggestion.
pub(crate) fn unknown_option(command: &Command, args: &[String]) -> Option<String> {
    walk(command, args).find_map(|item| match item {
        Item::Unknown("--help" | "-h") => None,
        Item::Unknown(typed) => {
            let option = typed.split('=').next().unwrap_or(typed);
            Some(if command.option(option).is_some() {
                format!("`{option}` takes no value")
            } else if let Some(close) = suggest_option(command, option) {
                format!("unknown option `{option}`, did you mean `{close}`?")
            } else {
                format!("unknown option `{option}`")
            })
        }
        _ => None,
    })
}

/// Why a command refused `args`, in words. Falls back to what the command
/// needs when nothing in particular is wrong with any one argument.
pub(crate) fn explain(command: &Command, args: &[String]) -> String {
    if let Some(why) = unknown_option(command, args) {
        return why;
    }
    for item in walk(command, args) {
        let Item::Known(option, name, value) = item else {
            continue;
        };
        let Some((meta, kind)) = option.value else {
            continue;
        };
        let Some(value) = value else {
            return format!("`{name}` needs a value: {name} {meta}");
        };
        match kind {
            Kind::Int if value.parse::<i64>().is_err() => {
                return format!("`{name}` needs a whole number, not `{value}`");
            }
            Kind::Number if value.parse::<f64>().is_err() => {
                return format!("`{name}` needs a number, not `{value}`");
            }
            Kind::OneOf(words) if !words.iter().any(|w| w.eq_ignore_ascii_case(value)) => {
                return match closest(value, words.iter().copied()) {
                    Some(close) => {
                        format!("`{name}` cannot be `{value}`, did you mean `{close}`?")
                    }
                    None => format!("`{name}` cannot be `{value}`; use {}", words.join(", ")),
                };
            }
            _ => {}
        }
    }
    let words = match command.positional {
        Positional::Word(words) => words,
        _ => &[],
    };
    if let Some(word) = args.iter().find(|a| !words.contains(&a.as_str())) {
        if let Some(close) = closest(word, words.iter().copied()) {
            return format!("`{word}` is not one of the choices, did you mean `{close}`?");
        }
    }
    format!("needs {}", command.needs)
}

fn suggest_option(command: &Command, typed: &str) -> Option<&'static str> {
    let names = command.options.iter().flat_map(|o| o.names.iter().copied());
    closest(
        typed,
        names.chain(["--help"]).filter(|n| n.starts_with("--")),
    )
}

/// The message for a first argument that is not a command.
pub(crate) fn unknown_command(typed: &str) -> String {
    if typed.starts_with('-') {
        return format!("unknown option `{typed}`; options go after a command");
    }
    if let Some(close) = closest(typed, COMMANDS.iter().map(|c| c.name)) {
        return format!("unknown command `{typed}`, did you mean `{close}`?");
    }
    if std::path::Path::new(typed).exists() {
        return format!("`{typed}` is a path, not a command; try `nucleation inspect {typed}`");
    }
    format!("unknown command `{typed}`")
}

/// The candidate `typed` most plausibly meant: the fewest edits away, or a
/// name one of them abbreviates. `None` when nothing is close enough to be
/// worth suggesting.
pub(crate) fn closest<'a>(
    typed: &str,
    candidates: impl Iterator<Item = &'a str>,
) -> Option<&'a str> {
    let typed = typed.to_ascii_lowercase();
    let bare = typed.trim_start_matches('-');
    if bare.is_empty() {
        return None;
    }
    // A third of the word may be wrong: one slip in a short name, a couple in
    // a long one.
    let budget = (bare.chars().count() / 3).max(1);
    candidates
        .filter_map(|candidate| {
            let name = candidate.trim_start_matches('-');
            let edits = edit_distance(bare, name);
            let abbreviates = bare.len() >= 3
                && name.len() >= 3
                && (name.starts_with(bare) || bare.starts_with(name));
            // A one-letter word is within one edit of every short name.
            let close = edits <= budget && edits < name.chars().count();
            // Between equals, people rarely get the first letter wrong.
            let other_start = bare.chars().next() != name.chars().next();
            (close || abbreviates).then_some(((edits, other_start), candidate))
        })
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, candidate)| candidate)
}

/// Edits between two words, counting a swap of neighbours as one.
fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let replaced = rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]);
            let mut best = replaced.min(rows[i - 1][j] + 1).min(rows[i][j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = best;
        }
    }
    rows[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    fn explained(command: &str, words: &[&str]) -> String {
        explain(find(command).unwrap(), &args(words))
    }

    /// Option spellings on the left of a match arm: `"-o" | "--out" => ...`.
    fn parsed_options(source: &str) -> BTreeSet<String> {
        let code = source.split("#[cfg(test)]").next().unwrap_or(source);
        let mut found = BTreeSet::new();
        for line in code.lines() {
            let Some((pattern, _)) = line.split_once("=>") else {
                continue;
            };
            if !pattern.trim_start().starts_with("\"-") {
                continue;
            }
            for piece in pattern.split('"') {
                if piece.len() > 1 && piece.starts_with('-') && !piece.contains(' ') {
                    found.insert(piece.to_string());
                }
            }
        }
        found.remove("--help");
        found.remove("-h");
        found
    }

    /// The table against the parsers it describes. A new option fails here
    /// until it is added above, which is what puts it in `--help`, in the
    /// completions and in the suggestions.
    #[test]
    fn the_table_lists_exactly_the_options_each_command_parses() {
        let sources = [
            ("animate", include_str!("animate.rs")),
            ("convert", include_str!("convert.rs")),
            ("diff", include_str!("diff.rs")),
            ("doctor", include_str!("doctor.rs")),
            ("door-stats", include_str!("door.rs")),
            ("evolve", include_str!("evolve.rs")),
            ("flow", include_str!("flow.rs")),
            ("info", include_str!("info.rs")),
            ("mcp", include_str!("../../../mcp/src/lib.rs")),
            ("init", include_str!("init.rs")),
            ("inspect", include_str!("info.rs")),
            ("mesh", include_str!("mesh.rs")),
            ("port", include_str!("port.rs")),
            ("query", include_str!("query.rs")),
            ("render", include_str!("video.rs")),
            ("scene", include_str!("scene.rs")),
            ("sdf", include_str!("sdf.rs")),
            ("test", include_str!("test.rs")),
            ("worldgen", include_str!("worldgen.rs")),
        ];
        // `fuzz` and `replay` share a file.
        let (fuzz, replay) = include_str!("fuzz.rs").split_once("fn run_replay").unwrap();
        let mut wrong = Vec::new();
        for (name, source) in sources
            .into_iter()
            .chain([("fuzz", fuzz), ("replay", replay)])
        {
            let listed: BTreeSet<String> = find(name)
                .unwrap()
                .options
                .iter()
                .flat_map(|o| o.names.iter().map(|n| n.to_string()))
                .collect();
            let parsed = parsed_options(source);
            assert!(!parsed.is_empty(), "found no options in {name}'s source");
            for option in parsed.difference(&listed) {
                wrong.push(format!(
                    "`{name}` accepts {option}, missing from cli_spec.rs"
                ));
            }
            for option in listed.difference(&parsed) {
                wrong.push(format!(
                    "cli_spec.rs lists {option}, which `{name}` does not accept"
                ));
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }

    #[test]
    fn every_command_main_dispatches_is_in_the_table() {
        let main = include_str!("../main.rs");
        let dispatched: BTreeSet<&str> = main
            .lines()
            .filter(|l| l.trim_start().starts_with("Some(\""))
            .flat_map(|l| l.split("Some(\"").skip(1))
            .filter_map(|rest| rest.split('"').next())
            .filter(|name| !name.starts_with('-') && *name != "run")
            .collect();
        let listed: BTreeSet<&str> = COMMANDS.iter().map(|c| c.name).collect();
        assert_eq!(dispatched, listed);
    }

    #[test]
    fn typos_get_the_option_that_was_meant() {
        for (command, typed, meant) in [
            ("test", "--rendr", "--render"),
            ("test", "--render-fail", "--render-failures"),
            ("test", "--render-fromat", "--render-format"),
            ("test", "--flter", "--filter"),
            ("test", "--Json", "--json"),
            ("port", "--formt", "--format"),
            ("convert", "--output", "--out"),
            ("init", "--templte", "--template"),
            ("fuzz", "--seds", "--seeds"),
        ] {
            assert_eq!(
                unknown_option(find(command).unwrap(), &args(&[typed])),
                Some(format!("unknown option `{typed}`, did you mean `{meant}`?")),
                "{command} {typed}"
            );
        }
        // Nothing close: say so without inventing a guess.
        assert_eq!(explained("info", &["--xyzzy"]), "unknown option `--xyzzy`");
        // Only the option is wrong, not what follows its `=`.
        assert_eq!(
            explained("test", &["--fliter=door"]),
            "unknown option `--fliter`, did you mean `--filter`?"
        );
        assert_eq!(
            explained("test", &["--json=yes"]),
            "`--json` takes no value"
        );
    }

    #[test]
    fn a_misspelled_command_gets_a_suggestion_and_a_stray_word_does_not() {
        assert!(unknown_command("tset").ends_with("did you mean `test`?"));
        assert!(unknown_command("rendr").ends_with("did you mean `render`?"));
        assert!(unknown_command("completion").ends_with("did you mean `completions`?"));
        assert_eq!(
            unknown_command("no-such-command"),
            "unknown command `no-such-command`"
        );
        assert_eq!(unknown_command("x"), "unknown command `x`");
        assert!(unknown_command("--json").contains("after a command"));
    }

    #[test]
    fn a_rejected_value_is_named() {
        assert_eq!(
            explained("test", &[".", "--trace-window", "two"]),
            "`--trace-window` needs a whole number, not `two`"
        );
        assert_eq!(
            explained("test", &[".", "--render"]),
            "`--render` needs a value: --render DIR"
        );
        assert_eq!(
            explained("port", &["a", "--out", "b", "--format", "litmatic"]),
            "`--format` cannot be `litmatic`, did you mean `litematic`?"
        );
        assert_eq!(
            explained("init", &["x", "--template", "slime"]),
            "`--template` cannot be `slime`, did you mean `slimestone`?"
        );
        assert!(explained("test", &["--json"]).starts_with("needs at least one file"));
        assert!(explained("completions", &["fsh"]).ends_with("did you mean `fish`?"));
    }

    #[test]
    fn an_option_value_is_never_mistaken_for_an_option() {
        let test = find("test").unwrap();
        assert_eq!(
            unknown_option(test, &args(&["--yaw", "-45", "--filter", "--odd"])),
            None
        );
        assert!(!wants_help(test, &args(&["--filter", "--help"])));
        assert!(wants_help(test, &args(&["--json", "--help"])));
        assert!(wants_help(test, &args(&["-h"])));
    }

    #[test]
    fn equals_signs_split_only_for_options_that_take_a_value() {
        let split = |words: &[&str]| normalize(args(words).into_iter());
        assert_eq!(
            split(&["test", "--filter=door", "."]),
            ["test", "--filter", "door", "."]
        );
        // Only the first `=` belongs to the option.
        assert_eq!(
            split(&["scene", "--set=0,0,0=minecraft:stone"]),
            ["scene", "--set", "0,0,0=minecraft:stone"]
        );
        assert_eq!(
            split(&["scene", "--set", "--x=y"]),
            ["scene", "--set", "--x=y"]
        );
        assert_eq!(split(&["test", "--json=yes"]), ["test", "--json=yes"]);
        assert_eq!(split(&["test", "a=b.schem"]), ["test", "a=b.schem"]);
        assert!(split(&[]).is_empty());
    }

    #[test]
    fn help_fits_a_terminal_and_names_every_option() {
        for command in COMMANDS {
            let help = command.help();
            for option in command.options {
                assert!(
                    help.contains(option.names[0]),
                    "{} {}",
                    command.name,
                    option.names[0]
                );
            }
            for line in help.lines() {
                assert!(line.chars().count() <= 100, "{}: {line:?}", command.name);
            }
        }
        for line in overview().lines() {
            assert!(line.chars().count() <= 80, "{line:?}");
        }
    }

    #[test]
    fn edit_distance_counts_a_swap_once() {
        assert_eq!(edit_distance("tset", "test"), 1);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("", "abc"), 3);
    }
}
