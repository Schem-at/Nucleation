#!/usr/bin/env python3
"""Render the teapot animation on the screen of the real schematic, as a 3D GIF.

    python3 tools/render_3d.py --nucleation PATH/TO/nucleation --pack client.jar

Flashes teapot.bin into ../synth/riscv_teapot_v1.schem once per frame, sets the
bulbs of the visible screen to that frame of the emulator's output, renders each
schematic with `nucleation render` and joins the images with ffmpeg. The pixels
come from the emulator: nothing is simulated in redstone here. The glow is added
afterwards, around the pixels that differ from a render with a dark screen.

`--pack` takes a resource pack or a Minecraft client jar; without it Nucleation
draws its built-in materials.
"""

import argparse
import os
import re
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
sys.path.insert(0, ROOT)

from rvkit import rom  # noqa: E402
from rvkit.emu import Machine  # noqa: E402
from rvkit.flash import FlashMap, flash  # noqa: E402

SCHEM = os.path.join(ROOT, "..", "synth", "riscv_teapot_v1.schem")
FRAMES = 24
BACKDROP = "0x0b0d14"
# Inputs: 0 the frames, 1 the same view with a dark screen.
FILTER = """
color={backdrop}:s={size}x{size}:r=12.5,split[b0][b1];
[b0][0]overlay=shortest=1,format=gbrp,crop={crop},scale={width}:-2:flags=area,split[f0][f1];
[b1][1]overlay=shortest=1,format=gbrp,crop={crop},scale={width}:-2:flags=area[dark];
[f0][dark]blend=all_expr='max(A-B,0)':shortest=1,split[l0][l1];
[l0]gblur=sigma=1.2,lutrgb=r=val*1.2:g=val:b=val*0.6[near];
[l1]gblur=sigma=7,lutrgb=r='min(val*3,255)':g='min(val*2.2,255)':b=val*0.8[far];
[f1]lutrgb=r=val*0.82:g=val*0.82:b=val*0.86[dim];
[dim][near]blend=all_mode=addition[x];
[x][far]blend=all_mode=addition,format=rgb24,split[c0][c1];
[c0]palettegen=max_colors={colors}:stats_mode=full[palette];
[c1][palette]paletteuse=dither=none:diff_mode=rectangle
"""


def pack(words):
    return b"".join(w.to_bytes(4, "little") for w in words)


def content(png, size, margin=0.02):
    """The crop that keeps everything in a transparent render, as W:H:X:Y."""
    command = ["ffmpeg", "-hide_banner", "-i", png, "-vf", "alphaextract,bbox", "-f", "null", "-"]
    log = subprocess.run(command, check=True, capture_output=True, text=True).stderr
    w, h, x, y = map(int, re.search(r"crop=(\d+):(\d+):(\d+):(\d+)", log).groups())
    m = int(margin * size)
    left, top = max(x - m, 0), max(y - m, 0)
    return f"{min(x + w + m, size) - left}:{min(y + h + m, size) - top}:{left}:{top}"


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("-o", "--out", default=os.path.join(ROOT, "gallery", "teapot_3d_screen.gif"))
    ap.add_argument("--nucleation", default="nucleation", help="the nucleation command")
    ap.add_argument("--pack", help="resource pack or client jar with the block textures")
    ap.add_argument("--yaw", default="34")
    ap.add_argument("--pitch", default="18")
    ap.add_argument("--zoom", default="1")
    ap.add_argument("--render-size", type=int, default=4800, help="size of the renders, before scaling down")
    ap.add_argument("--width", type=int, default=720, help="width of the GIF")
    ap.add_argument("--colors", type=int, default=128)
    ap.add_argument("--jobs", type=int, default=2, help="renders to run at the same time")
    ap.add_argument("--renders", help="folder that keeps the renders; those already there are used again")
    args = ap.parse_args()

    code = rom.load(os.path.join(ROOT, "roms", "teapot.bin"))
    frames = Machine(pack(code["imem"]), pack(code["dmem"])).run(frames=FRAMES).gpu.frames
    fmap = FlashMap.load(os.path.join(ROOT, "maps", "teapot-1.map.json"))

    def render(screen, png):
        if os.path.exists(png):
            return
        schem, part = f"{png}.schem", f"{png}.part.png"
        flash(SCHEM, fmap, {**code, "front": screen}, schem)
        size = str(args.render_size)
        command = [args.nucleation, "render", schem, "-o", part, "--width", size, "--height", size]
        command += ["--transparent", "--yaw", args.yaw, "--pitch", args.pitch, "--zoom", args.zoom]
        command += ["--pack", args.pack] if args.pack else []
        subprocess.run(command, check=True, stdout=subprocess.DEVNULL)
        os.unlink(schem)
        os.replace(part, png)

    with tempfile.TemporaryDirectory() as scratch:
        folder = args.renders or scratch
        os.makedirs(folder, exist_ok=True)
        dark = os.path.join(folder, "dark.png")
        images = [os.path.join(folder, f"{i:02}.png") for i in range(FRAMES)]
        with ThreadPoolExecutor(args.jobs) as pool:
            list(pool.map(render, [*frames, [0] * 128], [*images, dark]))
        graph = FILTER.format(
            backdrop=BACKDROP, size=args.render_size, crop=content(dark, args.render_size),
            width=args.width, colors=args.colors,
        )  # fmt: skip
        command = ["ffmpeg", "-v", "error", "-y", "-framerate", "12.5", "-i", os.path.join(folder, "%02d.png")]
        command += ["-loop", "1", "-framerate", "12.5", "-i", dark, "-filter_complex", graph]
        subprocess.run([*command, "-frames:v", str(FRAMES), "-loop", "0", args.out], check=True)
    print(f"{args.out}: {os.path.getsize(args.out):,} bytes")


if __name__ == "__main__":
    main()
