#!/usr/bin/env bash
# Build-environment health check. Answers "what am I missing?" and "why is my
# loop slow?" in one screen. Every problem comes with the command that fixes it.
#
#   tools/doctor.sh          report + warn
#   tools/doctor.sh --quiet  only print problems (for hooks / CI)
#
# Exit 1 if anything needs fixing. Tools only some jobs need (Node, Java,
# ffmpeg) are [optional]: reported, but they never fail the check.
#
# Thresholds are set where this repo actually started hurting: a 102 GB target
# with 774k files in debug/deps made a NO-OP `cargo check` take longer than 30s
# purely scanning fingerprints.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1

QUIET=0
case "${1:-}" in
  "") ;;
  --quiet) QUIET=1 ;;
  -h | --help) sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
  *) echo "usage: tools/doctor.sh [--quiet]" >&2; exit 2 ;;
esac

WARNINGS=0
ok()   { ((QUIET)) || printf '  \033[32m[ok]\033[0m        %s\n' "$1"; }
warn() { printf '  \033[33m[warn]\033[0m      %s\n' "$1"; WARNINGS=$((WARNINGS + 1)); }
optional() { ((QUIET)) || printf '  \033[36m[optional]\033[0m  %s\n' "$1"; }
fix()  { printf '              \033[1mfix:\033[0m %s\n' "$1"; }
info() { ((QUIET)) || printf '              %s\n' "$1"; }
head_() { ((QUIET)) || printf '\n\033[1m%s\033[0m\n' "$1"; }

# How this machine installs things: pkg <brew> <apt> <dnf> <pacman>
pkg() {
  if command -v brew >/dev/null 2>&1; then echo "brew install $1"
  elif command -v apt-get >/dev/null 2>&1; then echo "sudo apt-get install -y $2"
  elif command -v dnf >/dev/null 2>&1; then echo "sudo dnf install -y $3"
  elif command -v pacman >/dev/null 2>&1; then echo "sudo pacman -S --needed $4"
  elif [[ "$(uname)" == "Darwin" ]]; then echo "install Homebrew from https://brew.sh, then: brew install $1"
  else echo "install $2 with your package manager"
  fi
}

# at_least <major.minor> <wanted major.minor>
at_least() {
  local have_major=${1%%.*} have_minor=0 want_major=${2%%.*} want_minor=0
  [[ "$1" == *.* ]] && have_minor=${1#*.} && have_minor=${have_minor%%.*}
  [[ "$2" == *.* ]] && want_minor=${2#*.}
  ((have_major > want_major || (have_major == want_major && have_minor >= want_minor)))
}

# ------------------------------------------------------------------ tools
head_ "Tools you need"
if ! command -v cargo >/dev/null 2>&1; then
  warn "Rust is missing"
  fix "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
elif ! RUST_V=$(rustc --version 2>/dev/null); then
  warn "Rust is installed but rustc does not run"
  fix "rustup toolchain install stable && rustup default stable"
else
  ok "$RUST_V"
  for component in clippy rustfmt; do
    # rustup leaves a stub on PATH for components it has not installed.
    if ! "cargo-${component/rustfmt/fmt}" --version >/dev/null 2>&1; then
      warn "$component is missing"
      fix "rustup component add $component"
    fi
  done
fi

PY=$(command -v python3 || true)
if [[ -z "$PY" ]] || ! PY_V=$("$PY" -c 'import sys; print("%d.%d" % sys.version_info[:2])' 2>/dev/null); then
  warn "Python 3 is missing (tools/dev.sh, the Python SDK and the RISC-V firmware tools run on it)"
  fix "$(pkg python "python3 python3-venv" python3 python)"
elif ! at_least "$PY_V" 3.9; then
  warn "Python $PY_V is too old; 3.9 or later is needed"
  fix "$(pkg python "python3 python3-venv" python3 python)"
elif ! at_least "$PY_V" 3.12; then
  ok "Python $PY_V"
  optional "the Python SDK wheels need Python 3.12 or later, the RISC-V firmware tools 3.10"
  ((QUIET)) || fix "$(pkg python "python3 python3-venv" python3 python)"
else
  ok "Python $PY_V (also runs the Python SDK and the RISC-V firmware tools)"
fi

# ---------------------------------------------------------- optional tools
head_ "Tools some jobs need"
if command -v rustup >/dev/null 2>&1; then
  if rustup target list --installed 2>/dev/null | grep -qx wasm32-unknown-unknown; then
    ok "wasm32-unknown-unknown target"
  else
    optional "no wasm32 target: needed for the npm package and the browser apps"
    ((QUIET)) || fix "rustup target add wasm32-unknown-unknown"
  fi
fi

NODE_V=$(node --version 2>/dev/null | tr -d v)
if [[ -z "$NODE_V" ]]; then
  optional "no Node.js: needed for the npm package, Studio and the other browser apps"
  ((QUIET)) || fix "$(pkg node "nodejs npm" nodejs "nodejs npm")"
elif ! at_least "$NODE_V" 18; then
  optional "Node.js $NODE_V is too old; 18 or later is needed (CI uses 22)"
  ((QUIET)) || fix "$(pkg node "nodejs npm" nodejs "nodejs npm")"
else
  ok "Node.js $NODE_V (npm package, Studio)"
fi

# Everything here compiles, so ask javac: a plain Java runtime has none. macOS
# ships one that only asks you to install a JDK, so run it. JAVA_HOME wins, as
# it does for Gradle and tools/oracle-world.
JAVAC="${JAVA_HOME:+$JAVA_HOME/bin/}javac"
JAVA_V=$("$JAVAC" -version 2>&1 | sed -n 's/^javac \([0-9][0-9]*\).*/\1/p' | head -1)
if [[ -n "${JAVA_HOME:-}" ]]; then
  JAVA_FIX="point JAVA_HOME at a JDK 25, or unset it to use the one on PATH"
else
  JAVA_FIX="$(pkg "--cask temurin@25" openjdk-25-jdk java-25-openjdk-devel jdk-openjdk)"
fi
if [[ -z "$JAVA_V" ]]; then
  optional "no JDK: needed for the Kotlin/Java bindings, the Minecraft plugins and the 26.2 oracle world ('tools/dev.sh oracle vanilla')"
  ((QUIET)) || fix "$JAVA_FIX"
elif ((JAVA_V < 21)); then
  optional "Java $JAVA_V is too old: 21 builds the bindings, 25 the Fabric mods and the vanilla oracle"
  ((QUIET)) || fix "$JAVA_FIX"
elif ((JAVA_V < 25)); then
  ok "Java $JAVA_V"
  optional "the Fabric mods and the 26.2 oracle world need Java 25"
  ((QUIET)) || fix "$JAVA_FIX"
else
  ok "Java $JAVA_V (JVM bindings, Minecraft plugins, 26.2 oracle world)"
fi

if command -v ffmpeg >/dev/null 2>&1; then
  ok "$(ffmpeg -version 2>/dev/null | sed -n '1s/^\(ffmpeg version [^ ]*\).*/\1/p')"
else
  optional "no ffmpeg: needed to render mp4, webm and mov (nucleation render, test --render)"
  ((QUIET)) || fix "$(pkg ffmpeg ffmpeg ffmpeg ffmpeg)"
fi

# ------------------------------------------------------------------- disk
head_ "Disk"
# Cargo writes to CARGO_TARGET_DIR when it is set, which may be another disk.
TARGET="${CARGO_TARGET_DIR:-target}"
DISK_OF="$TARGET"
[[ -d "$DISK_OF" ]] || DISK_OF=.
# -P keeps each filesystem on one line; -k is the only unit BSD and GNU share.
read -r DISK_AVAIL_K DISK_PCT < <(df -Pk "$DISK_OF" | awk 'NR==2{gsub("%","",$5); print $4, $5}')
DISK_AVAIL_G=$((DISK_AVAIL_K / 1048576))
if ((DISK_AVAIL_G < 25)); then
  warn "only ${DISK_AVAIL_G} GiB free (${DISK_PCT}% used); a full build needs about 25"
  fix "rm -rf $TARGET/debug    # or everything: cargo clean"
elif ((DISK_PCT > 90)); then
  warn "disk ${DISK_PCT}% full (${DISK_AVAIL_G} GiB free)"
  fix "rm -rf $TARGET/debug/incremental"
else
  ok "${DISK_AVAIL_G} GiB free (${DISK_PCT}% used)"
fi

# ----------------------------------------------------------------- target
head_ "Target directory"
if [[ -d "$TARGET" ]]; then
  TARGET_K=$(du -sk "$TARGET" 2>/dev/null | cut -f1)
  TARGET_G=$((TARGET_K / 1048576))
  if ((TARGET_G > 40)); then
    warn "$TARGET is ${TARGET_G} GB"
    fix "rm -rf $TARGET/debug    # keeps release and wasm32; or everything: cargo clean"
  elif ((TARGET_G > 20)); then
    ok "$TARGET is ${TARGET_G} GB (watch it)"
  else
    ok "$TARGET is ${TARGET_G} GB"
  fi

  if [[ -d "$TARGET/debug/deps" ]]; then
    DEPS_N=$(/bin/ls "$TARGET/debug/deps" 2>/dev/null | wc -l | tr -d ' ')
    if ((DEPS_N > 200000)); then
      warn "${DEPS_N} files in $TARGET/debug/deps; scanning them alone costs seconds per check"
      fix "rm -rf $TARGET/debug"
    else
      ok "${DEPS_N} files in $TARGET/debug/deps"
    fi
  fi

  if [[ -d "$TARGET/debug/incremental" ]]; then
    INC_K=$(du -sk "$TARGET/debug/incremental" 2>/dev/null | cut -f1)
    INC_G=$((INC_K / 1048576))
    if ((INC_G > 5)); then
      warn "incremental cache is ${INC_G} GB (always safe to delete)"
      fix "rm -rf $TARGET/debug/incremental"
    else
      ok "incremental cache ${INC_G} GB"
    fi
  fi
else
  ok "no $TARGET yet"
fi

# ---------------------------------------------------------------- sccache
head_ "Compiler cache"
if command -v sccache >/dev/null 2>&1; then
  # `cargo config get` is nightly-only, so read the committed config directly.
  if grep -qE '^\s*rustc-wrapper\s*=\s*"[^"]*(sccache|rustc-wrapper\.sh)"' .cargo/config.toml 2>/dev/null \
     || [[ -n "${RUSTC_WRAPPER:-}" ]]; then
    ok "sccache active ($(sccache --version))"
    if ((!QUIET)); then
      sccache -s 2>/dev/null | grep -Ei 'compile requests|cache hits|cache misses|cache size' \
        | sed 's/^/              /'
    fi
  else
    warn "sccache is installed but not used: build.rustc-wrapper is gone from .cargo/config.toml"
    fix "git checkout .cargo/config.toml"
  fi
else
  warn "sccache is missing; each feature set and each cargo clean rebuilds all 159 dependencies"
  if [[ "$(uname)" == "Darwin" ]] || command -v brew >/dev/null 2>&1; then
    fix "$(pkg sccache sccache sccache sccache)"
  else
    fix "cargo install sccache --locked"
  fi
fi

# ----------------------------------------------------------------- linker
head_ "Linker"
# On Apple Silicon the Xcode default is ld-prime (ld64 >= 1000), which is
# already the fast linker — lld is NOT a win here and is not installed.
LD_V=$(ld -v 2>&1 | head -1)
if [[ "$LD_V" =~ PROJECT:ld-([0-9]+) ]]; then
  LD_MAJOR="${BASH_REMATCH[1]}"
  if ((LD_MAJOR >= 1000)); then
    ok "Apple ld-prime (ld-${LD_MAJOR}), already the fast one"
  else
    warn "old Apple linker (ld-${LD_MAJOR})"
    fix "softwareupdate --list    # then install the newest Command Line Tools"
  fi
elif command -v ld >/dev/null 2>&1; then
  info "linker: $LD_V"
else
  warn "no linker; Rust cannot build without one"
  if [[ "$(uname)" == "Darwin" ]]; then
    fix "xcode-select --install"
  else
    fix "$(pkg gcc build-essential gcc base-devel)"
  fi
fi

# --------------------------------------------------------------- debuginfo
head_ "Dev profile"
if grep -qE '^\s*debug\s*=\s*(0|false|"line-tables-only")' Cargo.toml 2>/dev/null; then
  ok "dev profile trims debuginfo (this is what keeps target/ small)"
else
  warn "[profile.dev] in Cargo.toml emits full debuginfo, which grew target/ to 100 GB before"
  fix "set debug = \"line-tables-only\" under [profile.dev] in Cargo.toml"
fi

# ------------------------------------------------- concurrent cargo / IDE
head_ "Concurrency"
# Two cargo invocations with DIFFERENT feature sets block each other on the
# build-directory lock and each maintain their own artifacts. RustRover's
# flycheck (`cargo check --workspace --all-targets`) is the usual offender.
CARGOS=$(pgrep -fl 'bin/cargo (check|build|test)' 2>/dev/null | wc -l | tr -d ' ')
if ((CARGOS > 1)); then
  warn "${CARGOS} cargo processes running; those sharing a target directory wait for each other"
  ((QUIET)) || pgrep -fl 'bin/cargo (check|build|test)' 2>/dev/null \
    | sed -E 's/^([0-9]+) .*(check|build|test)/  \1 ... \2/' | cut -c1-140 | sed 's/^/              /'
  fix "give the IDE the canonical feature set (docs/DEV.md), or its own target directory"
elif ((CARGOS == 1)); then
  info "1 cargo process running"
  ok "no lock contention"
else
  ok "no cargo processes running"
fi

# ------------------------------------------------------------------ result
if ((WARNINGS)); then
  printf '\n\033[33m%d warning(s)\033[0m; background in docs/DEV.md\n' "$WARNINGS"
  exit 1
fi
((QUIET)) || printf '\n\033[32mbuild environment healthy\033[0m\n'
