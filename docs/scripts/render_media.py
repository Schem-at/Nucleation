#!/usr/bin/env python3
"""Render a schematic to a GIF, an MP4 and a poster PNG for the docs.

    python3 docs/scripts/render_media.py slimestone-engine
    python3 docs/scripts/render_media.py teapot-screen --schematic frames/ --draft
    python3 docs/scripts/render_media.py path/to/my-shot.json --set ticks=400

A shot is a JSON file, by path or by name from docs/scripts/shots/. README.md
beside this script lists its keys. Nucleation draws every block; ffmpeg only
scales and encodes. Needs the `nucleation` CLI, ffmpeg and Python 3.9+.
"""

import argparse
import concurrent.futures
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]

DEFAULTS = {
    "schematic": None,        # a file, or a directory with one schematic per frame
    "scene": None,            # or `nucleation scene` arguments that build it
    "size": [960, 540],       # output pixels
    "supersample": 2,         # render this many times larger, then scale down
    "background": "#0d1117",
    "ticks": 100,             # how long to simulate
    "fps": 20,
    "ticks_per_frame": 1.0,   # 1 at 20 fps is real time
    "hold_ms": [400, 800],    # still time before and after
    "camera": ["0:45,35.26,1"],  # TICK:YAW,PITCH,ZOOM[,PAN_X,PAN_Y,PAN_Z]
    "render_args": [],        # anything else for `nucleation render`
    "poster_tick": 0,         # the tick, or in a directory the frame, of the PNG
    "gif": {"width": None, "colors": 128, "dither": "none"},
    "mp4": {"crf": 16},
}
FRAME_FILES = {".schem", ".schematic", ".litematic", ".nbt", ".snbt"}
VIDEO = ["-c:v", "libx264", "-preset", "slow", "-movflags", "+faststart",
         "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709"]


def fail(message):
    sys.exit(f"render_media: {message}")


def load_shot(name, overrides):
    path = Path(name)
    if not path.is_file():
        path = HERE / "shots" / f"{name}.json"
    if not path.is_file():
        known = ", ".join(sorted(p.stem for p in (HERE / "shots").glob("*.json")))
        fail(f"no shot `{name}`; use a JSON file or one of: {known}")
    try:
        given = json.loads(path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as error:
        fail(f"{path}: {error}")
    given.pop("about", None)
    for item in overrides:
        key, equals, value = item.partition("=")
        if not equals:
            fail(f"--set takes KEY=VALUE, not `{item}`")
        try:
            given[key] = json.loads(value)
        except json.JSONDecodeError:
            given[key] = value
    unknown = sorted(set(given) - set(DEFAULTS))
    if unknown:
        fail(f"{path.name}: unknown key {', '.join(unknown)}; known: {', '.join(DEFAULTS)}")
    shot = {**DEFAULTS, **given}
    for key in ("gif", "mp4"):  # false turns an output off
        if shot[key] is not False:
            shot[key] = {**DEFAULTS[key], **(given.get(key) or {})}
    return path.stem, shot


def check(shot):
    """Catch what would otherwise fail, or look wrong, after a long render."""
    width, height = shot["size"]
    if width % 2 or height % 2:
        fail(f"size {width}x{height}: H.264 needs even numbers")
    if shot["ticks_per_frame"] <= 0 or shot["fps"] <= 0:
        fail("fps and ticks_per_frame must be above zero")
    if shot["gif"] and abs(100 / shot["fps"] - round(100 / shot["fps"])) > 1e-9:
        fail(f"a GIF cannot play at {shot['fps']} fps: use 10, 20, 25 or 50, or set gif=false")


def run(command, dry_run=False):
    command = [str(part) for part in command]
    if dry_run:
        print(shlex.join(command))
        return
    done = subprocess.run(command, capture_output=True, text=True)
    if done.returncode:
        fail(f"{shlex.join(command[:2])} failed:\n{(done.stderr or done.stdout).strip()}")


def look(shot, pack):
    """The `nucleation render` options that every frame shares."""
    width, height = (n * shot["supersample"] for n in shot["size"])
    args = ["--width", width, "--height", height, "--transparent"]
    return args + (["--pack", pack] if pack else []) + shot["render_args"]


def record(tool, shot, source, pack, work, dry_run):
    """Simulate a schematic into one near-lossless master. Returns ffmpeg input."""
    master = work / "master.mov"
    command = [tool, "render", source, "-o", master, *look(shot, pack),
               "--ticks", shot["ticks"], "--fps", shot["fps"],
               "--tick-ms", 1000 / (shot["fps"] * shot["ticks_per_frame"]),
               "--hold-start-ms", shot["hold_ms"][0], "--hold-end-ms", shot["hold_ms"][1]]
    for key in shot["camera"]:
        command += ["--camera", key]
    run(command, dry_run)
    poster = shot["hold_ms"][0] / 1000 * shot["fps"] + shot["poster_tick"] / shot["ticks_per_frame"]
    return ["-i", master], round(poster)


def draw_frames(tool, shot, folder, pack, work, jobs, dry_run):
    """Draw one still per schematic, for a run too long to simulate in one take."""
    natural = lambda p: [int(t) if t.isdigit() else t for t in re.split(r"(\d+)", p.name)]
    files = sorted((p for p in folder.iterdir() if p.suffix in FRAME_FILES), key=natural)
    if not files:
        fail(f"{folder} holds no schematics")
    if len(shot["camera"]) > 1:
        fail("the camera cannot move in a directory of frames: give one `camera` key")
    yaw, pitch, zoom = shot["camera"][0].split(":")[1].split(",")[:3]
    options = [*look(shot, pack), "--yaw", yaw, "--pitch", pitch, "--zoom", zoom, "--tight"]

    def draw(item):
        number, file = item
        run([tool, "render", file, "-o", work / f"{number:06}.png", *options], dry_run)

    with concurrent.futures.ThreadPoolExecutor(jobs) as pool:
        list(pool.map(draw, enumerate(files)))
    return ["-framerate", shot["fps"], "-i", work / "%06d.png"], round(shot["poster_tick"])


def encode(ffmpeg, shot, source, poster, out, name, dry_run):
    """Cut the master into the finished files. Returns their paths."""
    width, height = shot["size"]
    color = "0x" + shot["background"].lstrip("#")
    # Scale while still transparent, so edges blend into the background once.
    base = (f"color={color}:s={width}x{height}:r={shot['fps']},format=gbrp[bg];"
            f"[0:v]scale={width}:{height}:flags=lanczos,format=gbrap[fg];"
            f"[bg][fg]overlay=shortest=1:format=gbrp")
    start = [ffmpeg, "-v", "error", "-y", *source, "-filter_complex"]
    jobs = {out / f"{name}.png": [
        f"{base},select=eq(n\\,{poster})", "-frames:v", 1, "-update", 1]}
    if shot["mp4"]:
        jobs[out / f"{name}.mp4"] = [
            f"{base},scale=out_color_matrix=bt709:out_range=tv,format=yuv420p",
            *VIDEO, "-crf", shot["mp4"]["crf"]]
    if shot["gif"]:
        gif = shot["gif"]
        shrink = f",scale={gif['width']}:-2:flags=lanczos" if gif["width"] else ""
        jobs[out / f"{name}.gif"] = [
            f"{base}{shrink},split[a][b];"
            f"[a]palettegen=max_colors={gif['colors']}:stats_mode=full:reserve_transparent=0[p];"
            f"[b][p]paletteuse=dither={gif['dither']}:diff_mode=rectangle"]
    with concurrent.futures.ThreadPoolExecutor() as pool:
        list(pool.map(lambda job: run([*start, *job[1], job[0]], dry_run), jobs.items()))
    return list(jobs)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("shot", help="a name from docs/scripts/shots/, or a JSON file")
    parser.add_argument("--schematic", help="film this file, or a directory of frames")
    parser.add_argument("--set", action="append", default=[], metavar="KEY=VALUE",
                        help="override one key of the shot; repeatable")
    parser.add_argument("--out", type=Path, default=ROOT / "render_work" / "media",
                        help="output directory (default: render_work/media, which git ignores)")
    parser.add_argument("--pack", default=os.environ.get("NUCLEATION_PACK"),
                        help="resource pack or client JAR (default: $NUCLEATION_PACK)")
    parser.add_argument("--nucleation", default="nucleation", help="the CLI to run")
    parser.add_argument("--ffmpeg", default="ffmpeg")
    parser.add_argument("--jobs", type=int, default=4, help="stills to draw at once (default 4)")
    parser.add_argument("--draft", action="store_true", help="half size, no supersampling")
    parser.add_argument("--dry-run", action="store_true", help="print the commands only")
    args = parser.parse_args()

    name, shot = load_shot(args.shot, args.set)
    if args.draft:
        shot["size"] = [n // 4 * 2 for n in shot["size"]]
        shot["supersample"] = 1
    check(shot)
    if not args.dry_run:
        for tool in (args.nucleation, args.ffmpeg):
            if not shutil.which(tool):
                fail(f"`{tool}` not found")

    args.out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="render-media-") as scratch:
        work = Path(scratch)
        if args.schematic:
            source = Path(args.schematic)
        elif shot["scene"]:
            source = work / "scene.schem"
            run([args.nucleation, "scene", *shot["scene"], "-o", source], args.dry_run)
        elif shot["schematic"]:
            source = ROOT / shot["schematic"]
        else:
            fail(f"`{name}` has no build yet: pass --schematic")
        if not source.exists() and not args.dry_run:
            fail(f"{source} does not exist")

        if source.is_dir():
            film, poster = draw_frames(
                args.nucleation, shot, source, args.pack, work, args.jobs, args.dry_run)
        else:
            film, poster = record(args.nucleation, shot, source, args.pack, work, args.dry_run)
        for path in encode(args.ffmpeg, shot, film, poster, args.out, name, args.dry_run):
            if not args.dry_run:
                print(f"{path}  {path.stat().st_size / 1024:.0f} KB")


if __name__ == "__main__":
    main()
