#!/usr/bin/env bash
# Render flagship_cruiser.gif, flagship_elevator.gif and flagship_elevator.png from
# the schematics.
# Needs ffmpeg, python3 and a resource pack: NUCLEATION_PACK=/path/pack.zip ./film.sh
# Everything filmed is also checked: a machine that misses its marks stops the script.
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

# gif NAME WIDTH FPS COLORS CROP: the film as a GIF. Few colours and no dithering keep
# edges sharp and the file small. The palette is taken from the CROP in the middle of
# the frame, or the sky would use it up.
gif() {
    ffmpeg -v error -y -r "$3" -i "$work/$1.mp4" -vf "scale=$2:-2:flags=area,split[a][b];\
[a]crop=$5,palettegen=max_colors=$4:stats_mode=full:reserve_transparent=0[p];\
[b][p]paletteuse=dither=none:diff_mode=rectangle" -r "$3" "$work/$1.gif"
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
gif flagship_cruiser 480 50/3 40 'iw*0.42:ih*0.5'

# The elevator: called to floor 2, then 1, then back to 0. The camera swings from the
# wiring round to the front, rides along with the car, and ends where it began.
python3 - "$here/flagship_elevator.test.json" "$work/flagship_elevator/flagship_elevator.test.json" <<'PY'
import json, sys

# The tour the schematic tests knows the buttons, and how the car looks at each floor.
tour = json.load(open(sys.argv[1]))[1]
button, arrived = {}, {}
for floor, press, tick in zip((1, 2, 0), tour["actions"], (300, 600, 900)):
    button[floor] = press["use"]
    arrived[floor] = [c for c in tour["checks"]
                      if c["tick"] == tick and c["expect"] in ("blocks", "entities")]
trips = [(20, 2, 268), (270, 1, 418), (420, 0, 600)]
json.dump([{
    "name": "0, 2, 1, 0",
    "settle": "in-world",
    "actions": [{"tick": call, "use": button[floor]} for call, floor, _ in trips],
    "checks": [{**c, "tick": seen} for _, floor, seen in trips for c in arrived[floor]]
    + [{"tick": 600, "expect": "initial"}, {"tick": 600, "expect": "quiescent"}],
}], open(sys.argv[2], "w"))
PY
keys="$(python3 - <<'PY'
import math

END = 600

def part(a, b, t):
    return min(1, max(0, (t - a) / (b - a)))

def ease(a, b, t):
    u = part(a, b, t)
    return u * u * (3 - 2 * u)

def car(t):
    return 14 * part(30, 220, t) - 7 * part(275, 370, t) - 7 * part(425, 520, t)

for t in range(0, END + 1, 10):
    near = ease(0, 110, t) - ease(490, END, t)
    yaw = -2 - 24 * math.cos(2 * math.pi * t / END) - 28 * (1 - near)
    y = sum(car(t + 4 * i) for i in range(-6, 7)) / 13
    print(f"--camera {t}:{yaw:.2f},{24 - 5 * near:.2f},{1.45 + 1.45 * near:.3f},"
          f"{2.2 * near:.2f},{near * (y - 8.5):.2f},{2.5 * near:.2f}")
PY
)"
# shellcheck disable=SC2086
"$NUCLEATION" test "$work/flagship_elevator" --render "$work" --render-format mp4 \
    --width 960 --height 1200 --sphere-fit --fps 12.5 --speed 3.5 \
    --hold-start-ms 200 --hold-end-ms 200 $keys
gif flagship_elevator 360 12.5 64 'iw*0.4:ih*0.4'

for made in flagship_cruiser.gif flagship_elevator.gif flagship_elevator.png; do
    cp "$work/$made" "$here/"
    ls -l "$here/$made"
done
