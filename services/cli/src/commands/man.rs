//! `nucleation man [--install]` — the manual, from inside the binary.
//!
//! The page is mdoc(7), mandoc-native, embedded at compile time so the
//! binary and its documentation cannot drift apart. On a terminal it opens
//! through the system's own man(1); piped, the raw roff comes out, so
//! `nucleation man | mandoc -a` and friends work.
//!
//! `man/nucleation.1` holds the prose. [`page`] adds what [`super::cli_spec`]
//! knows better: every command the prose does not cover, and the options of
//! all of them. A new command or option is in the manual as soon as it is in
//! that table.

use std::io::IsTerminal as _;
use std::io::Write as _;

use super::cli_spec::{self, Command};

/// The hand-written part. Read it through [`page`].
const PROSE: &str = include_str!("../../man/nucleation.1");

/// What the hand-written synopses of `test` and `port` leave out, and the
/// lines it goes in front of.
const TEST_PATHS: &str = ".Op Ar path | -\n";
const TEST_SYNOPSIS: &str = ".Op Fl -render Ar dir\n\
     .Op Fl -render-failures Ar dir\n\
     .Op Fl -render-format Ar format\n\
     .Op Fl -camera Ar tick:yaw,pitch,zoom\n";
const PORT_OUT: &str = ".Fl -out Ar dir\n";
const PORT_SYNOPSIS: &str = ".Op Fl -format Cm litematic | schem\n";

/// Said about a command beyond its summary and options.
fn remarks(name: &str) -> &'static str {
    match name {
        "init" => {
            "Writes a build as\n\
             .Pa .snbt ,\n\
             tests for it as\n\
             .Pa .test.json ,\n\
             both in one\n\
             .Pa .litematic ,\n\
             and a\n\
             .Pa README.md\n\
             on how to change them.\n\
             The template\n\
             .Cm redstone\n\
             is a lever that lights a lamp,\n\
             .Cm slimestone\n\
             a slime and honey flying machine that goes out and comes back, and\n\
             .Cm circuit\n\
             a 2-bit adder with typed ports.\n\
             Files that already exist are kept unless\n\
             .Fl -force\n\
             is given.\n"
        }
        "test" => {
            ".Fl -render\n\
             writes one file per case into a directory, and\n\
             .Fl -render-failures\n\
             only the failing ones.\n\
             GIF and PNG need nothing else installed; mp4, webm and mov need\n\
             .Xr ffmpeg 1 .\n\
             A\n\
             .Fl -camera\n\
             keyframe is a tick, a yaw and pitch in degrees and a zoom factor,\n\
             then optionally an offset in blocks for the point it looks at.\n\
             Repeat it and the camera moves in a straight line between keyframes:\n\
             .Bd -literal -offset indent\n\
             nucleation test . --render out \\e\n\
             \x20   --camera 0:45,30,1 --camera 40:135,30,1.5\n\
             .Ed\n"
        }
        "port" => {
            "The files are\n\
             .Pa .litematic\n\
             unless\n\
             .Fl -format Cm schem\n\
             asks for Sponge\n\
             .Pa .schem ,\n\
             which WorldEdit reads.\n\
             Both carry their tests.\n"
        }
        "doctor" => {
            "Runs a small circuit through the simulator, then looks for\n\
             .Xr ffmpeg 1\n\
             and the encoders mp4, webm and mov need, a resource pack that loads,\n\
             free disk space in the current directory, and the JIT compiler that\n\
             .Cm mcp\n\
             can use.\n\
             It also looks for what only the SDKs and the repository use:\n\
             Python 3.12 for the Python SDK and the RISC\\-V firmware tools,\n\
             Node.js 18 for the npm SDK and Studio, and a JDK 25 for replaying\n\
             the oracle world in Minecraft 26.4.1.\n\
             Each line is\n\
             .Ql [ok] ,\n\
             .Ql [optional]\n\
             for an optional feature that is unavailable, or\n\
             .Ql [problem] ,\n\
             and the last two come with a one-line fix.\n\
             Only a problem makes the exit status 1.\n\
             .Fl -json\n\
             prints an object with\n\
             .Va ok ,\n\
             .Va version\n\
             and\n\
             .Va checks ,\n\
             where each check has a\n\
             .Va name , status , detail\n\
             and\n\
             .Va fix .\n"
        }
        "completions" => {
            "The script covers every command, option and fixed choice of value.\n\
             It is generated, so load it again after an upgrade.\n"
        }
        _ => "",
    }
}

/// The whole manual: the prose with the table's entries spliced in.
pub(crate) fn page() -> String {
    let prose_synopsis = PROSE.split(".Sh DESCRIPTION").next().unwrap_or(PROSE);
    let mut synopsis = String::new();
    let mut entries = String::new();
    for command in cli_spec::COMMANDS.iter().filter(|c| c.name != "help") {
        if !prose_synopsis.contains(&format!("\n.Cm {}\n", command.name)) {
            synopsis.push_str(&format!(
                ".Nm\n.Cm {}\n.Ar {}\n",
                command.name,
                argument(command.usage)
            ));
        }
        if !in_prose(command) {
            entries.push_str(&entry(command));
        }
    }
    let mut page = before(PROSE, ".Sh DESCRIPTION\n", &synopsis);
    page = before(&page, ".El\n.Sh THE SHELL\n", &entries);
    page = before(&page, TEST_PATHS, TEST_SYNOPSIS);
    page = before(&page, PORT_OUT, PORT_SYNOPSIS);
    for command in cli_spec::COMMANDS.iter().filter(|c| in_prose(c)) {
        page = end_of_entry(&page, command.name, &details(command));
    }
    before(
        &page,
        ".Sh EXAMPLES\n",
        ".Pp\n\
         .Cm doctor\n\
         exits 1 when it finds a problem.\n",
    )
}

/// Does the prose introduce this command? It still leaves the options to the
/// table.
fn in_prose(command: &Command) -> bool {
    PROSE.contains(&format!("\n.It Cm {}", command.name))
}

/// `page` with `extra` in front of `anchor`. The tests check that every
/// anchor exists; without one the prose stays as it is.
fn before(page: &str, anchor: &str, extra: &str) -> String {
    page.replacen(anchor, &format!("{extra}{anchor}"), 1)
}

/// `page` with `extra` at the end of the entry for command `name`.
fn end_of_entry(page: &str, name: &str, extra: &str) -> String {
    let Some(start) = page.find(&format!("\n.It Cm {name}")) else {
        return page.to_string();
    };
    let body = start + 1;
    let end = page[body..]
        .find("\n.It Cm ")
        .map_or(page.len(), |next| body + next + 1);
    format!("{}{extra}{}", &page[..end], &page[end..])
}

/// A list entry for a command the prose does not have.
fn entry(command: &Command) -> String {
    let mut summary = command.summary.to_string();
    summary[..1].make_ascii_uppercase();
    format!(
        ".It Cm {} Ar {}\n{}.\n{}",
        command.name,
        argument(command.usage),
        text(&summary),
        details(command)
    )
}

/// Remarks, options and examples.
fn details(command: &Command) -> String {
    let mut out = remarks(command.name).to_string();
    if !command.options.is_empty() {
        out.push_str(".Bl -tag -width Ds\n");
        for option in command.options {
            let names: Vec<String> = option
                .names
                .iter()
                .map(|n| format!("Fl {}", n.strip_prefix('-').unwrap_or(n)))
                .collect();
            out.push_str(&format!(".It {}", names.join(" , ")));
            if let Some((meta, _)) = option.value {
                out.push_str(&format!(" Ar {}", argument(meta)));
            }
            out.push_str(&format!("\n{}", text(option.help)));
            if let Some((_, cli_spec::Kind::OneOf(words))) = option.value {
                out.push_str(&format!(": {}", text(&words.join(", "))));
            }
            out.push('\n');
        }
        out.push_str(".El\n");
    }
    if !command.examples.is_empty() {
        // Literal, because a wrapped command cannot be copied.
        out.push_str(".Bd -literal -offset indent\n");
        for example in command.examples {
            out.push_str(&format!("{}\n", text(example)));
        }
        out.push_str(".Ed\n");
    }
    out
}

/// Characters roff would otherwise restyle, which breaks copying an option or
/// a command out of the page.
fn text(plain: &str) -> String {
    let mut out = String::with_capacity(plain.len());
    for c in plain.chars() {
        match c {
            '\\' => out.push_str("\\e"),
            '-' => out.push_str("\\-"),
            '\'' => out.push_str("\\(aq"),
            '`' => out.push_str("\\(ga"),
            '~' => out.push_str("\\(ti"),
            '^' => out.push_str("\\(ha"),
            _ => out.push(c),
        }
    }
    out
}

/// [`text`] as one macro argument, so none of its words is read as a macro.
fn argument(plain: &str) -> String {
    format!("\"{}\"", text(plain).replace('"', "\\(dq"))
}

pub(crate) fn man_main(mut args: impl Iterator<Item = String>) {
    match args.next().as_deref() {
        Some("--install") => install(),
        Some(_) => crate::usage_and_exit(),
        None => show(),
    }
}

fn show() {
    if std::io::stdout().is_terminal() {
        // Through the real man(1), so the pager, styling and MANPAGER all
        // behave exactly as the user configured them.
        let dir = std::env::temp_dir();
        let path = dir.join("nucleation.1");
        if std::fs::write(&path, page()).is_ok() {
            let status = std::process::Command::new("man").arg(&path).status();
            if matches!(status, Ok(s) if s.success()) {
                return;
            }
        }
    }
    // Piped, or no man(1) around: the roff itself.
    let _ = std::io::stdout().write_all(page().as_bytes());
}

fn install() {
    let mut candidates: Vec<std::path::PathBuf> = vec![
        "/opt/homebrew/share/man/man1".into(),
        "/usr/local/share/man/man1".into(),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        candidates.push(std::path::PathBuf::from(home).join(".local/share/man/man1"));
    }
    for dir in candidates {
        if std::fs::create_dir_all(&dir).is_err() {
            continue;
        }
        let target = dir.join("nucleation.1");
        if std::fs::write(&target, page()).is_ok() {
            println!("installed {}", target.display());
            if dir.starts_with(std::env::var_os("HOME").unwrap_or_default()) {
                println!(
                    "note: `man nucleation` needs that tree on the man path — \
                     add to your shell rc if it is not:\n  export MANPATH=\"$HOME/.local/share/man:$MANPATH\""
                );
            }
            return;
        }
    }
    eprintln!("no writable man1 directory found — run with enough rights, or copy by hand:");
    eprintln!("  nucleation man > nucleation.1  # then place it on your man path");
    std::process::exit(2);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The part of the page about one command.
    fn section(page: &str, name: &str) -> String {
        let start = page
            .find(&format!("\n.It Cm {name}"))
            .unwrap_or_else(|| panic!("`{name}` is not in the manual"));
        let rest = &page[start + 1..];
        let end = rest.find("\n.It Cm ").unwrap_or(rest.len());
        rest[..end].to_string()
    }

    #[test]
    fn every_command_has_an_entry_and_a_synopsis() {
        let page = page();
        let (synopsis, _) = page.split_once(".Sh DESCRIPTION").unwrap();
        for command in cli_spec::COMMANDS.iter().filter(|c| c.name != "help") {
            section(&page, command.name);
            assert!(
                synopsis.contains(&format!("\n.Cm {}\n", command.name)),
                "{} has no synopsis",
                command.name
            );
        }
    }

    /// The completions list the same table, so with this neither can offer
    /// something the other does not have.
    #[test]
    fn every_option_of_every_command_is_in_its_entry() {
        let page = page();
        let mut missing = Vec::new();
        for command in cli_spec::COMMANDS.iter().filter(|c| c.name != "help") {
            let entry = section(&page, command.name);
            for option in command.options {
                let names: Vec<String> = option
                    .names
                    .iter()
                    .map(|n| format!("Fl {}", &n[1..]))
                    .collect();
                let item = format!("\n.It {}", names.join(" , "));
                let listed = entry
                    .match_indices(&item)
                    .any(|(at, _)| entry[at + item.len()..].starts_with(['\n', ' ']));
                if !listed {
                    missing.push(format!("{} {}", command.name, option.names.join("|")));
                }
            }
        }
        assert!(missing.is_empty(), "{missing:#?}");
    }

    #[test]
    fn the_doctor_entry_has_every_status_and_field() {
        let entry = section(&page(), "doctor");
        for word in [
            "[ok]",
            "[optional]",
            "[problem]",
            "Va name , status , detail",
            "Va fix",
        ] {
            assert!(entry.contains(word), "{word}");
        }
        for tool in ["Python 3.12", "Node.js 18", "JDK 25"] {
            assert!(entry.contains(tool), "{tool}");
        }
    }

    /// Also proves that every anchor `page` splices at still exists.
    #[test]
    fn what_the_table_adds_lands_where_it_belongs() {
        let page = page();
        assert!(section(&page, "test").contains("camera moves"));
        assert!(section(&page, "port").contains(": litematic, schem\n"));
        let (synopsis, _) = page.split_once(".Sh DESCRIPTION").unwrap();
        for option in ["-render Ar", "-camera Ar", "-format Cm litematic | schem"] {
            assert!(synopsis.contains(&format!(".Op Fl {option}")), "{option}");
        }
        assert!(section(&page, "completions").contains("bash|zsh|fish"));
        assert!(page.contains("exits 1 when it finds a problem"));
    }

    /// Stricter than "no errors": the generated part adds no warning either.
    #[test]
    fn mandoc_warns_about_nothing_we_generate() {
        use std::process::{Command as Process, Stdio};
        let lint = |roff: &str| {
            let mut child = Process::new("mandoc")
                .args(["-T", "lint", "-W", "warning"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .ok()?;
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(roff.as_bytes()).unwrap();
            drop(stdin);
            let out = child.wait_with_output().unwrap();
            // Some mandocs report on stdout, others on stderr.
            Some(format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ))
        };
        let (Some(whole), Some(prose)) = (lint(&page()), lint(PROSE)) else {
            return; // no mandoc here
        };
        let warnings = |text: &str| text.lines().filter(|l| l.contains("mandoc:")).count();
        assert!(warnings(&whole) <= warnings(&prose), "{whole}");
    }

    #[test]
    fn what_people_copy_survives_roff() {
        assert_eq!(
            text(r"a-b 'c' `d` ~/e\f"),
            r"a\-b \(aqc\(aq \(gad\(ga \(ti/e\ef"
        );
        assert_eq!(argument("say \"No\""), "\"say \\(dqNo\\(dq\"");
    }
}
