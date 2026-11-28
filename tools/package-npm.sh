#!/usr/bin/env bash
# Assemble the publishable npm package from the generated JS glue + the wasm binary.
# Usage: tools/package-npm.sh [out_dir]   (default: dist/npm)
#
# Optional environment knobs:
#   NUCLEATION_WASM_PROFILE   - Named feature preset: full (default), viewer, core, sim, voxelize
#   NUCLEATION_WASM_FEATURES  - Explicit Cargo features (overrides NUCLEATION_WASM_PROFILE)
#   NUCLEATION_WASM_BUILD_STD - auto (default: use nightly -Z build-std + panic_immediate_abort
#                               + -Z location-detail=none when available), 1 (require), 0 (stable)
#   NUCLEATION_WASM_SPLIT     - 1 to also emit slim split WASM variants in $OUT/variants/
#   NUCLEATION_FORCE_REBUILD  - 1 to bypass the input-hash guard
set -euo pipefail
cd "$(dirname "$0")/.."

OUT="${1:-dist/npm}"

profile_features() {
  case "$1" in
    full)     printf '%s' "bridge,mc-tick,meshing,voxelize,legacy-upgrade" ;;
    viewer)   printf '%s' "bridge,meshing,legacy-upgrade" ;;
    core)     printf '%s' "bridge" ;;
    sim)      printf '%s' "bridge,mc-tick" ;;
    voxelize) printf '%s' "bridge,voxelize" ;;
    *)
      echo "package-npm.sh: unknown NUCLEATION_WASM_PROFILE='$1' (expected full|viewer|core|sim|voxelize)" >&2
      exit 1
      ;;
  esac
}

PROFILE="${NUCLEATION_WASM_PROFILE:-full}"
FEATURES="${NUCLEATION_WASM_FEATURES:-$(profile_features "$PROFILE")}"
SPLIT="${NUCLEATION_WASM_SPLIT:-0}"
BUILD_STD_MODE="${NUCLEATION_WASM_BUILD_STD:-auto}"

# Detect whether nightly + rust-src + wasm32-unknown-unknown are available for
# `-Z build-std=std,panic_abort -Z build-std-features=panic_immediate_abort`
# + `-Z location-detail=none` (strips panic formatting, rustc_demangle, and
# source .rs paths from the WASM binary).
has_nightly_build_std() {
  command -v rustup >/dev/null 2>&1 \
    && rustup toolchain list 2>/dev/null | grep -q '^nightly' \
    && rustup component list --toolchain nightly --installed 2>/dev/null | grep -q '^rust-src' \
    && rustup target list --toolchain nightly --installed 2>/dev/null | grep -q '^wasm32-unknown-unknown$'
}

USE_BUILD_STD=0
case "$BUILD_STD_MODE" in
  1|true|yes)
    if ! has_nightly_build_std; then
      echo "package-npm.sh: NUCLEATION_WASM_BUILD_STD=1 requires nightly + rust-src + wasm32-unknown-unknown" >&2
      exit 1
    fi
    USE_BUILD_STD=1
    ;;
  auto)
    if has_nightly_build_std; then
      USE_BUILD_STD=1
    fi
    ;;
  0|false|no)
    USE_BUILD_STD=0
    ;;
  *)
    echo "package-npm.sh: invalid NUCLEATION_WASM_BUILD_STD='$BUILD_STD_MODE' (expected auto|1|0)" >&2
    exit 1
    ;;
esac

# ---------------------------------------------------------------- input guard
if stat -f '%N %z %m' Cargo.toml >/dev/null 2>&1; then
  STAT_FLAG=-f; STAT_FMT='%N %z %m'          # BSD / macOS
elif stat -c '%n %s %Y' Cargo.toml >/dev/null 2>&1; then
  STAT_FLAG=-c; STAT_FMT='%n %s %Y'          # GNU / Linux
else
  echo "package-npm.sh: cannot determine stat(1) flavour; refusing to guess" >&2
  exit 1
fi

stamp_inputs() {
  printf 'features=%s\nsplit=%s\nbuild_std=%s\n' "$FEATURES" "$SPLIT" "$USE_BUILD_STD"
  find src crates bindings/js bindings/npm build.rs Cargo.toml Cargo.lock \
    -type f \( -name '*.rs' -o -name '*.toml' -o -name '*.lock' -o -name '*.mjs' \
               -o -name '*.ts' -o -name '*.mts' -o -name '*.json' -o -name '*.md' \) \
    -exec stat "$STAT_FLAG" "$STAT_FMT" {} + 2>/dev/null | sort
}

STAMP_FILE="$OUT/.build-stamp"
STAMP="$(stamp_inputs | shasum -a 256 | cut -d' ' -f1)"

if [[ -z "${NUCLEATION_FORCE_REBUILD:-}" \
      && -f "$STAMP_FILE" && -f "$OUT/nucleation.wasm" \
      && "$(cat "$STAMP_FILE" 2>/dev/null)" == "$STAMP" ]]; then
  echo "npm package in $OUT is up to date (inputs unchanged) — skipping."
  echo "  force with NUCLEATION_FORCE_REBUILD=1"
  exit 0
fi

build_wasm() {
  local feat="$1"
  local dest="$2"
  if [[ "$USE_BUILD_STD" == "1" ]]; then
    # Separate target dir for nightly build-std so we don't thrash stable caches.
    local nightly_target="${CARGO_TARGET_DIR:-target}/wasm-nightly"
    RUSTFLAGS="${RUSTFLAGS:-} -Z unstable-options -C panic=immediate-abort -Z location-detail=none" \
      cargo +nightly build \
        --target-dir "$nightly_target" \
        --profile wasm-release \
        --target wasm32-unknown-unknown \
        --lib \
        --no-default-features \
        --features "$feat" \
        -Z build-std=std,panic_abort
    cp "$nightly_target/wasm32-unknown-unknown/wasm-release/nucleation.wasm" "$dest"
  else
    cargo build \
      --profile wasm-release \
      --target wasm32-unknown-unknown \
      --lib \
      --no-default-features \
      --features "$feat"
    cp "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/wasm-release/nucleation.wasm" "$dest"
  fi

  if command -v wasm-opt >/dev/null 2>&1; then
    wasm-opt -Oz \
      --low-memory-unused \
      --enable-bulk-memory \
      --enable-sign-ext \
      --enable-nontrapping-float-to-int \
      --enable-mutable-globals \
      --enable-multivalue \
      --enable-reference-types \
      "$dest" -o "$dest"
  fi
}

rm -rf "$OUT"
mkdir -p "$OUT"
cp bindings/js/*.mjs bindings/js/*.d.ts bindings/js/*.d.mts "$OUT"/
build_wasm "$FEATURES" "$OUT/nucleation.wasm"

if [[ "$SPLIT" == "1" ]]; then
  mkdir -p "$OUT/variants"
  for variant in core viewer sim voxelize; do
    vfeat="$(profile_features "$variant")"
    echo "Building WASM variant '$variant' (features: $vfeat)..."
    build_wasm "$vfeat" "$OUT/variants/nucleation-${variant}.wasm"
  done
  cat > "$OUT/variants.mjs" <<'EOF'
// URLs for optional feature-split WASM modules built via NUCLEATION_WASM_SPLIT=1.
// Pass any of these to diplomat.config.mjs (or a dedicated Web Worker) to load
// only the domain you need on initial page load.
export const WASM_VARIANTS = {
  full: new URL("./nucleation.wasm", import.meta.url),
  core: new URL("./variants/nucleation-core.wasm", import.meta.url),
  viewer: new URL("./variants/nucleation-viewer.wasm", import.meta.url),
  sim: new URL("./variants/nucleation-sim.wasm", import.meta.url),
  voxelize: new URL("./variants/nucleation-voxelize.wasm", import.meta.url),
};
EOF
fi

cp bindings/npm/package.json "$OUT/"
cp bindings/npm/README.md "$OUT/"
mkdir -p "$OUT/veneer"
cp bindings/npm/veneer/*.mjs bindings/npm/veneer/*.d.ts "$OUT/veneer/"

cat > "$OUT/diplomat.config.mjs" <<'EOF'
// Isomorphic: fs.readFileSync accepts file:// URLs in Node; the browser
// branch fetches the same URL relative to the module.
export default {
  wasm_path: new URL("./nucleation.wasm", import.meta.url),
};
EOF

sed -i.bak "s#'../diplomat.config.mjs'#'./diplomat.config.mjs'#" "$OUT/diplomat-wasm.mjs" && rm "$OUT/diplomat-wasm.mjs.bak"

if command -v bun >/dev/null 2>&1; then
  bun build "$OUT/index.mjs" \
    --outfile="$OUT/index.bundle.mjs" \
    --target=browser \
    --format=esm \
    --minify \
    --external=./diplomat.config.mjs \
    --external=fs >/dev/null
  node -e '
    const fs = require("fs");
    const p = process.argv[1];
    const split = process.argv[2] === "1";
    const pkg = JSON.parse(fs.readFileSync(p, "utf8"));
    pkg.main = "index.bundle.mjs";
    if (pkg.exports && pkg.exports["."]) pkg.exports["."].default = "./index.bundle.mjs";
    if (split) {
      pkg.exports["./variants"] = { default: "./variants.mjs" };
      if (!pkg.files.includes("variants/")) pkg.files.push("variants/");
      if (!pkg.files.includes("variants.mjs")) pkg.files.push("variants.mjs");
    }
    fs.writeFileSync(p, JSON.stringify(pkg, null, 2) + "\n");
  ' "$OUT/package.json" "$SPLIT"
fi

printf '%s' "$STAMP" > "$STAMP_FILE"

echo "npm package assembled in $OUT (profile=$PROFILE build_std=$USE_BUILD_STD split=$SPLIT)"
