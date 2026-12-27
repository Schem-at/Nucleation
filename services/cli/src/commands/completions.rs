//! `nucleation completions bash|zsh|fish`: a completion script on stdout.
//!
//! Generated from [`super::cli_spec`], so a new option completes as soon as it
//! is listed there.

use std::fmt::Write as _;

use super::cli_spec::{Command, Kind, Opt, Positional, COMMANDS};

pub(crate) fn completions_main(mut args: impl Iterator<Item = String>) {
    use std::io::Write as _;
    let script = match args.next().as_deref() {
        Some("bash") => bash(),
        Some("zsh") => zsh(),
        Some("fish") => fish(),
        _ => crate::usage_and_exit(),
    };
    if args.next().is_some() {
        crate::usage_and_exit();
    }
    // `source <(nucleation completions ...)` may stop reading early.
    let _ = std::io::stdout().write_all(script.as_bytes());
}

fn names(command: &Command) -> Vec<&'static str> {
    command
        .options
        .iter()
        .flat_map(|o| o.names.iter().copied())
        .chain(["--help"])
        .collect()
}

fn first_words(positional: Positional) -> Vec<&'static str> {
    match positional {
        Positional::Word(words) | Positional::WordThenFiles(words) => words.to_vec(),
        Positional::Command => COMMANDS.iter().map(|c| c.name).collect(),
        Positional::None | Positional::Files | Positional::Text => Vec::new(),
    }
}

/// Bash 3.2 compatible: that is what macOS ships. An empty `COMPREPLY` falls
/// through to readline's own file completion (`-o default`), which quotes
/// spaces correctly.
fn bash() -> String {
    let mut out = String::from(
        "# bash completion for nucleation. Load it from ~/.bashrc with:\n\
         #   eval \"$(nucleation completions bash)\"\n\
         _nucleation() {\n\
         \x20 local cur prev cmd opts=\"\" words=\"\"\n\
         \x20 COMPREPLY=()\n\
         \x20 cur=\"${COMP_WORDS[COMP_CWORD]}\"\n\
         \x20 prev=\"${COMP_WORDS[COMP_CWORD-1]}\"\n\
         \x20 cmd=\"${COMP_WORDS[1]}\"\n\
         \x20 if [ \"$COMP_CWORD\" -eq 1 ]; then\n",
    );
    let commands: Vec<&str> = COMMANDS.iter().map(|c| c.name).collect();
    let _ = write!(
        out,
        "    COMPREPLY=( $(compgen -W \"{} --help --version\" -- \"$cur\") )\n\
         \x20   return 0\n\
         \x20 fi\n\
         \x20 case \"$cmd $prev\" in\n",
        commands.join(" ")
    );
    for command in COMMANDS {
        let mut plain: Vec<String> = Vec::new();
        for option in command.options {
            let pattern = |n: &&str| format!("\"{} {n}\"", command.name);
            match option.value {
                Some((_, Kind::OneOf(words))) => {
                    let patterns: Vec<String> = option.names.iter().map(&pattern).collect();
                    let _ = writeln!(
                        out,
                        "    {}) COMPREPLY=( $(compgen -W \"{}\" -- \"$cur\") ); return 0 ;;",
                        patterns.join("|"),
                        words.join(" ")
                    );
                }
                Some(_) => plain.extend(option.names.iter().map(pattern)),
                None => {}
            }
        }
        if !plain.is_empty() {
            let _ = writeln!(out, "    {}) return 0 ;;", plain.join("|"));
        }
    }
    out.push_str("  esac\n  case \"$cmd\" in\n");
    for command in COMMANDS {
        let _ = write!(
            out,
            "    {}) opts=\"{}\"",
            command.name,
            names(command).join(" ")
        );
        let words = first_words(command.positional);
        if !words.is_empty() {
            let _ = write!(
                out,
                "; [ \"$COMP_CWORD\" -eq 2 ] && words=\"{}\"",
                words.join(" ")
            );
        }
        out.push_str(" ;;\n");
    }
    out.push_str(
        "  esac\n\
         \x20 case \"$cur\" in\n\
         \x20   -*) COMPREPLY=( $(compgen -W \"$opts\" -- \"$cur\") ) ;;\n\
         \x20   *) COMPREPLY=( $(compgen -W \"$words\" -- \"$cur\") ) ;;\n\
         \x20 esac\n\
         \x20 return 0\n\
         }\n\
         complete -o default -F _nucleation nucleation\n",
    );
    out
}

/// Inside single quotes, with the characters `_arguments` gives a meaning to
/// escaped.
fn zsh_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\'' => out.push_str("'\\''"),
            '[' | ']' | ':' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

fn zsh_value(option: &Opt) -> String {
    let Some((meta, kind)) = option.value else {
        return String::new();
    };
    let action = match kind {
        Kind::File => "_files".to_string(),
        Kind::Dir => "_files -/".to_string(),
        Kind::OneOf(words) => format!("({})", words.join(" ")),
        // A lone space shows the placeholder as a message.
        Kind::Text | Kind::Int | Kind::Number => " ".to_string(),
    };
    format!(":{}:{action}", zsh_text(meta))
}

fn zsh() -> String {
    let mut out = String::from(
        "#compdef nucleation\n\
         # zsh completion for nucleation. Either load it from ~/.zshrc, after compinit:\n\
         #   source <(nucleation completions zsh)\n\
         # or save it as _nucleation in a directory on your fpath.\n\
         _nucleation() {\n\
         \x20 local curcontext=\"$curcontext\" cmd\n\
         \x20 local -a commands\n\
         \x20 commands=(\n",
    );
    for command in COMMANDS {
        let _ = writeln!(out, "    '{}:{}'", command.name, zsh_text(command.summary));
    }
    out.push_str(
        "  )\n\
         \x20 if (( CURRENT == 2 )); then\n\
         \x20   _describe -t commands 'nucleation command' commands\n\
         \x20   return\n\
         \x20 fi\n\
         \x20 cmd=$words[2]\n\
         \x20 shift words\n\
         \x20 (( CURRENT-- ))\n\
         \x20 case $cmd in\n",
    );
    for command in COMMANDS {
        let _ = writeln!(out, "    {})", command.name);
        out.push_str("      _arguments \\\n");
        for option in command.options {
            let value = zsh_value(option);
            for name in option.names {
                // Offer every spelling, and stop offering any of them once one
                // is used, unless the option repeats.
                let guard = if option.repeats {
                    "*".to_string()
                } else {
                    format!("({})", option.names.join(" "))
                };
                let _ = writeln!(
                    out,
                    "        '{guard}{name}[{}]{value}' \\",
                    zsh_text(option.help)
                );
            }
        }
        out.push_str("        '(- *)--help[show help]'");
        match command.positional {
            Positional::Files => out.push_str(" \\\n        '*:file:_files'"),
            Positional::WordThenFiles(words) => {
                let _ = write!(
                    out,
                    " \\\n        '1:what:({})' \\\n        '*:file:_files'",
                    words.join(" ")
                );
            }
            Positional::Word(words) => {
                let _ = write!(out, " \\\n        '1:what:({})'", words.join(" "));
            }
            Positional::Command => {
                out.push_str(" \\\n        '1:command:{_describe -t commands command commands}'");
            }
            Positional::Text => out.push_str(" \\\n        '1:text: '"),
            Positional::None => {}
        }
        out.push_str("\n      ;;\n");
    }
    out.push_str(
        "  esac\n\
         }\n\
         if [[ \"$funcstack[1]\" == _nucleation ]]; then\n\
         \x20 _nucleation \"$@\"\n\
         else\n\
         \x20 compdef _nucleation nucleation\n\
         fi\n",
    );
    out
}

fn fish_text(text: &str) -> String {
    text.replace('\\', "\\\\").replace('\'', "\\'")
}

fn fish() -> String {
    let mut out = String::from(
        "# fish completion for nucleation. Install it with:\n\
         #   nucleation completions fish > ~/.config/fish/completions/nucleation.fish\n\
         complete -c nucleation -f\n\
         complete -c nucleation -n __fish_use_subcommand -l help -d 'show help'\n\
         complete -c nucleation -n __fish_use_subcommand -l version -d 'show the version'\n",
    );
    for command in COMMANDS {
        let _ = writeln!(
            out,
            "complete -c nucleation -n __fish_use_subcommand -a {} -d '{}'",
            command.name,
            fish_text(command.summary)
        );
    }
    for command in COMMANDS {
        let on = format!(
            "complete -c nucleation -n '__fish_seen_subcommand_from {}'",
            command.name
        );
        match command.positional {
            Positional::Files => {
                let _ = writeln!(out, "{on} -F");
            }
            Positional::WordThenFiles(words) => {
                let _ = writeln!(out, "{on} -F -a '{}'", words.join(" "));
            }
            Positional::Word(_) | Positional::Command => {
                let words = first_words(command.positional).join(" ");
                let _ = writeln!(out, "{on} -a '{words}'");
            }
            Positional::None | Positional::Text => {}
        }
        for option in command.options {
            out.push_str(&on);
            for name in option.names {
                let _ = match name.strip_prefix("--") {
                    Some(long) => write!(out, " -l {long}"),
                    None => write!(out, " -s {}", name.trim_start_matches('-')),
                };
            }
            match option.value {
                None => {}
                Some((_, Kind::File)) => out.push_str(" -r -F"),
                Some((_, Kind::Dir)) => out.push_str(" -x -a '(__fish_complete_directories)'"),
                Some((_, Kind::OneOf(words))) => {
                    let _ = write!(out, " -x -a '{}'", words.join(" "));
                }
                Some((_, Kind::Text | Kind::Int | Kind::Number)) => out.push_str(" -x"),
            }
            let _ = writeln!(out, " -d '{}'", fish_text(option.help));
        }
        let _ = writeln!(out, "{on} -l help -d 'show help'");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::process::{Command as Process, Stdio};

    /// Run `script` in `shell`, or `None` when that shell is not installed.
    fn run(shell: &str, flags: &[&str], script: &str) -> Option<String> {
        let mut child = Process::new(shell)
            .args(flags)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .ok()?;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success() && stderr.is_empty(),
            "{shell}: {stderr}"
        );
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    #[test]
    fn every_command_and_option_is_in_every_script() {
        let (bash, zsh, fish) = (bash(), zsh(), fish());
        for command in COMMANDS {
            for script in [&bash, &zsh, &fish] {
                assert!(script.contains(command.name), "{}", command.name);
            }
            for name in command.options.iter().flat_map(|o| o.names) {
                assert!(bash.contains(name), "bash: {} {name}", command.name);
                assert!(zsh.contains(name), "zsh: {} {name}", command.name);
                let fish_name = match name.strip_prefix("--") {
                    Some(long) => format!("-l {long}"),
                    None => format!("-s {}", &name[1..]),
                };
                let listed = fish.lines().any(|l| {
                    l.contains(&format!("_from {}'", command.name)) && l.contains(&fish_name)
                });
                assert!(listed, "fish: {} {name}", command.name);
            }
        }
    }

    #[test]
    fn the_scripts_parse_in_the_shells_installed_here() {
        run("bash", &["-n"], &bash());
        run("zsh", &["-f", "-n"], &zsh());
        run("fish", &["--no-execute"], &fish());
    }

    /// What pressing tab offers, asked of a real bash.
    #[test]
    fn bash_completes_commands_options_and_values() {
        let complete = |words: &[&str]| {
            let quoted: Vec<String> = words.iter().map(|w| format!("'{w}'")).collect();
            let script = format!(
                "{}\nCOMP_WORDS=({})\nCOMP_CWORD={}\n_nucleation\necho \"${{COMPREPLY[*]}}\"\n",
                bash(),
                quoted.join(" "),
                words.len() - 1
            );
            run("bash", &["--norc"], &script).map(|s| s.trim().to_string())
        };
        let Some(commands) = complete(&["nucleation", "comp"]) else {
            return; // no bash here
        };
        assert_eq!(commands, "completions");
        let ask = |words: &[&str]| complete(words).unwrap();
        assert_eq!(
            ask(&["nucleation", "test", "--render"]),
            "--render --render-failures --render-format"
        );
        assert_eq!(ask(&["nucleation", "test", "--cam"]), "--camera");
        assert_eq!(
            ask(&["nucleation", "test", "--render-format", "m"]),
            "mp4 mov"
        );
        assert_eq!(
            ask(&["nucleation", "port", "--format", ""]),
            "litematic schem"
        );
        assert_eq!(
            ask(&["nucleation", "init", "x", "--template", ""]),
            "redstone slimestone circuit"
        );
        assert_eq!(ask(&["nucleation", "query", "b"]), "block-entities");
        assert_eq!(ask(&["nucleation", "help", "evo"]), "evolve");
        // Nothing of ours: readline completes the file name.
        assert_eq!(ask(&["nucleation", "test", "--render", "o"]), "");
        assert_eq!(ask(&["nucleation", "test", "bui"]), "");
    }
}
