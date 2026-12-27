#!/usr/bin/env bash
# Rebuild flagship_cruiser.{slime,test.json,schem} from their source,
# crates/mc-lab/tests/flagship_cruiser.rs, and run the finished schematic's own test.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
cd "$here/../.."
work="$(mktemp -d "${TMPDIR:-/tmp}/cruiser.XXXXXX")"
trap 'rm -rf "$work"' EXIT

CRUISER_SNBT="$work/flagship_cruiser.snbt" \
    cargo test --locked -p mc-lab --test flagship_cruiser -- --ignored write_the_files
cp "$here/flagship_cruiser.test.json" "$work/"

# Set NUCLEATION to use a CLI that is already built.
if [ -z "${NUCLEATION:-}" ]; then
    cargo build --locked --release -p nucleation-cli
    NUCLEATION="${CARGO_TARGET_DIR:-target}/release/nucleation"
fi
"$NUCLEATION" port --format schem --out "$work/out" "$work/flagship_cruiser.snbt"
cp "$work/out/flagship_cruiser.schem" "$here/"
"$NUCLEATION" test "$here/flagship_cruiser.schem"
