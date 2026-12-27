#!/usr/bin/env bash
# Run the C++, PHP and Kotlin quickstarts and check that each prints the same,
# correct output.
#
#   tools/check-quickstarts.sh                 every language installed here
#   tools/check-quickstarts.sh cpp php         only these; missing tools now fail
#
# Builds the native library first, unless NUCLEATION_LIBRARY_PATH names one.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1

EXPECTED='size: 3x2x1, blocks: 6
from bytes: 6 blocks
before: minecraft:redstone_lamp[lit=false]
after: minecraft:redstone_lamp[lit=true]
error: Parse: structure SNBT did not parse: '

LANGUAGES=("$@")
REQUIRED=1
if ((${#LANGUAGES[@]} == 0)); then
  LANGUAGES=(cpp php kotlin)
  REQUIRED=0
fi

case "$(uname)" in
  Darwin) FILE=libnucleation.dylib ;;
  *) FILE=libnucleation.so ;;
esac
if [[ -n "${NUCLEATION_LIBRARY_PATH:-}" ]]; then
  LIB="$NUCLEATION_LIBRARY_PATH"
else
  cargo build --release --lib --features bridge-full || exit 1
  LIB="${CARGO_TARGET_DIR:-target}/release/$FILE"
fi
[[ -f "$LIB" ]] || { echo "no native library at $LIB" >&2; exit 1; }
LIB="$(cd "$(dirname "$LIB")" && pwd)/$(basename "$LIB")"
LIB_DIR="$(dirname "$LIB")"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
FAILED=0

# check <name> <command...>: the command's stdout has to start with EXPECTED.
check() {
  local name="$1" got; shift
  if ! got="$("$@" 2>"$WORK/stderr")"; then
    printf 'FAILED  %s: exited with an error\n%s\n' "$name" "$got"
    tail -30 "$WORK/stderr"
    FAILED=1
  elif [[ "$got" != "$EXPECTED"* ]]; then
    printf 'FAILED  %s: unexpected output\n' "$name"
    diff <(printf '%s\n' "$EXPECTED") <(printf '%s\n' "$got")
    FAILED=1
  else
    printf 'ok      %s\n' "$name"
  fi
}

# have <language> <what is missing> <test command...>
have() {
  local language="$1" missing="$2"; shift 2
  "$@" >/dev/null 2>&1 && return 0
  if ((REQUIRED)); then
    echo "FAILED  $language: needs $missing"
    FAILED=1
  else
    echo "skipped $language: needs $missing"
  fi
  return 1
}

cpp() { # cpp <standard>
  "${CXX:-c++}" "-std=c++$1" -Wall -Wextra -Werror -I bindings/cpp \
    bindings/cpp/examples/quickstart.cpp -L "$LIB_DIR" -lnucleation \
    "-Wl,-rpath,$LIB_DIR" -o "$WORK/quickstart-$1" || return 1
  # A cdylib built by cargo records an absolute path as its name on macOS.
  DYLD_LIBRARY_PATH="$LIB_DIR" LD_LIBRARY_PATH="$LIB_DIR" "$WORK/quickstart-$1"
}

php_() { NUCLEATION_LIBRARY_PATH="$LIB" php "$@"; }

java_runs() { "${JAVA_HOME:+$JAVA_HOME/bin/}java" -version; }

for language in "${LANGUAGES[@]}"; do
  case "$language" in
    cpp)
      have cpp "a C++17 compiler" command -v "${CXX:-c++}" || continue
      check "C++17" cpp 17
      check "C++20" cpp 20
      ;;
    php)
      have php "PHP 8.1 with the FFI extension" \
        php -r 'exit(PHP_VERSION_ID >= 80100 && extension_loaded("ffi") ? 0 : 1);' || continue
      check "PHP" php_ bindings/php/examples/quickstart.php
      if php_ tools/binding_checks/php_memory.php >/dev/null; then
        echo "ok      PHP buffers"
      else
        echo "FAILED  PHP buffers"
        FAILED=1
      fi
      ;;
    kotlin)
      have kotlin "Gradle" command -v gradle || continue
      have kotlin "Java 21" java_runs || continue
      check "Kotlin" gradle --quiet --console=plain -p bindings/kotlin quickstart \
        "-PnucleationLibraryDir=$LIB_DIR"
      ;;
    *)
      echo "usage: tools/check-quickstarts.sh [cpp] [php] [kotlin]" >&2
      exit 2
      ;;
  esac
done
exit "$FAILED"
