#!/usr/bin/env bash
# Rebuild {flagship_cruiser,flagship_elevator}.{slime,test.json,schem} from their
# source, crates/mc-lab/tests/, and run each finished schematic's own test.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
cd "$here/../.."
work="$(mktemp -d "${TMPDIR:-/tmp}/flagship.XXXXXX")"
trap 'rm -rf "$work"' EXIT

CRUISER_SNBT="$work/flagship_cruiser.snbt" ELEVATOR_SNBT="$work/flagship_elevator.snbt" \
    cargo test --locked -p mc-lab --test flagship_cruiser --test flagship_elevator -- \
    --ignored write_the_files

# Set NUCLEATION to use a CLI that is already built.
if [ -z "${NUCLEATION:-}" ]; then
    cargo build --locked --release -p nucleation-cli
    NUCLEATION="${CARGO_TARGET_DIR:-target}/release/nucleation"
fi
for name in flagship_cruiser flagship_elevator; do
    cp "$here/$name.test.json" "$work/"
    "$NUCLEATION" port --format schem --out "$work/out" "$work/$name.snbt"
    cp "$work/out/$name.schem" "$here/"
done
"$NUCLEATION" test "$here/flagship_cruiser.schem" "$here/flagship_elevator.schem"
