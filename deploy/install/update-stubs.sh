#!/usr/bin/env bash
# Gives the binding packages the version of the `nucleation` crate. Run it after changing
# the version in crates/nucleation/Cargo.toml.
#
#   deploy/install/update-stubs.sh           # update them
#   deploy/install/update-stubs.sh --check   # only say whether they match (exit code 1 if not)
#
# This used to stamp the hand-written nucleation-stubs.php. Those stubs are gone: the PHP
# bindings are generated (tools/gen-bindings.sh) and carry no version, while the npm and
# Python packages do.
set -euo pipefail

usage() { sed -n '2,6s/^# \{0,1\}//p' "$0"; }

check=0
case "${1:-}" in
  "") ;;
  --check) check=1 ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

cd "$(dirname "$0")/../.."

# The first `version = "…"` or `"version": "…"` in a file: that of the package itself.
version_of() {
  sed -nE 's/^[[:space:]]*"?version"?[[:space:]]*[=:][[:space:]]*"([^"]+)".*/\1/p' "$1" | head -n 1
}

version="$(version_of crates/nucleation/Cargo.toml)"
if ! printf '%s' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.+-]+)?$'; then
  echo "no usable version in crates/nucleation/Cargo.toml: '$version'" >&2
  exit 1
fi

status=0
for file in bindings/npm/package.json bindings/python/pyproject.toml; do
  current="$(version_of "$file")"
  if [ -z "$current" ]; then
    echo "$file: no version found" >&2
    exit 1
  elif [ "$current" = "$version" ]; then
    echo "$file: $version"
  elif [ "$check" -eq 1 ]; then
    echo "$file: $current, but the crate is $version" >&2
    status=1
  else
    # Not `sed -i`, which GNU and BSD spell differently.
    tmp="$(mktemp)"
    awk -v v="$version" '
      !done && /^[[:space:]]*"?version"?[[:space:]]*[=:][[:space:]]*"/ {
        match($0, /[=:][[:space:]]*"[^"]*"/)
        head = substr($0, 1, RSTART - 1)
        tail = substr($0, RSTART + RLENGTH)
        sep = substr($0, RSTART, RLENGTH)
        sub(/"[^"]*"/, "\"" v "\"", sep)
        $0 = head sep tail
        done = 1
      }
      { print }' "$file" > "$tmp"
    cat "$tmp" > "$file"
    rm -f "$tmp"
    echo "$file: $current -> $version"
  fi
done
exit "$status"
