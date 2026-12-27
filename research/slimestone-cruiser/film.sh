#!/usr/bin/env bash
# Render flagship_cruiser.gif and flagship_elevator.png from the schematics.
# Needs ffmpeg, python3 and a resource pack: NUCLEATION_PACK=/path/pack.zip ./film.sh
# The GIF films the round trip the schematic tests. It takes a minute or so.
set -euo pipefail

: "${NUCLEATION_PACK:?set it to a resource pack}"
export NUCLEATION_PACK
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here/../.."
work="$(mktemp -d "${TMPDIR:-/tmp}/film.XXXXXX")"
trap 'rm -rf "$work"' EXIT

# Set NUCLEATION to use a CLI that is already built.
if [ -z "${NUCLEATION:-}" ]; then
    cargo build --locked --release -p nucleation-cli
    NUCLEATION="${CARGO_TARGET_DIR:-target}/release/nucleation"
fi

# scene NAME CASE: a folder with the build and that one case of its self-test.
scene() {
    mkdir "$work/$1"
    "$NUCLEATION" convert "$here/$1.schem" -o "$work/$1/$1.snbt"
    python3 -c 'import json, sys; json.dump([json.load(open(sys.argv[1]))[int(sys.argv[2])]], open(sys.argv[3], "w"))' \
        "$here/$1.test.json" "$2" "$work/$1/$1.test.json"
}

# The elevator at rest, from the front and from behind.
scene flagship_elevator 0
for view in front:30,18 back:215,30; do
    "$NUCLEATION" test "$work/flagship_elevator" --render "$work/${view%%:*}" --render-format png \
        --width 640 --height 800 --sphere-fit --camera "0:${view#*:},1.45,0,0,0"
done
ffmpeg -v error -y -i "$work/front/flagship_elevator.png" -i "$work/back/flagship_elevator.png" \
    -filter_complex hstack "$work/flagship_elevator.png"

# The cruiser: one turn round the ship while keeping up with it. It is under way
# from tick 47 to 527 and from 575 to 1055, and the camera closes in between docks.
keys="$(python3 - <<'PY'
END = 1100

def ease(a, b, t):
    u = min(1, max(0, (t - a) / (b - a)))
    return u * u * (3 - 2 * u)

def ship(t):
    leg = lambda start: min(1, max(0, (t - start) / 480))
    return leg(47) - leg(575)

for t in range(0, END + 1, 20):
    yaw = 360 * t / END - 35
    near = ease(40, 200, t) - ease(400, 540, t) + ease(580, 740, t) - ease(920, 1060, t)
    along = sum(ship(t + 5 * i) for i in range(-6, 7)) / 13
    print(f"--camera {t}:{yaw:.2f},{26 - 5 * near:.2f},{5.2 + 2.6 * near:.3f},{48 * along - 24:.2f},1,0")
PY
)"
scene flagship_cruiser 1
# shellcheck disable=SC2086  # the keys are many words on purpose
"$NUCLEATION" test "$work/flagship_cruiser" --render "$work" --render-format mp4 \
    --width 1280 --height 720 --sphere-fit --fps 20 --speed 7.5 \
    --hold-start-ms 200 --hold-end-ms 200 $keys

# Forty colours without dithering keeps edges sharp and the file under 3 MB. The
# palette is taken from the middle of the frame, or the sky would use it up.
ffmpeg -v error -y -r 50/3 -i "$work/flagship_cruiser.mp4" -vf "scale=480:-2:flags=area,split[a][b];\
[a]crop=iw*0.42:ih*0.5,palettegen=max_colors=40:stats_mode=full:reserve_transparent=0[p];\
[b][p]paletteuse=dither=none:diff_mode=rectangle" -r 50/3 "$work/flagship_cruiser.gif"

cp "$work/flagship_elevator.png" "$work/flagship_cruiser.gif" "$here/"
ls -l "$here/flagship_elevator.png" "$here/flagship_cruiser.gif"
