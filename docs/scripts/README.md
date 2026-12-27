# Rendering media for the docs

`render_media.py` turns a schematic into a GIF, an MP4 and a poster PNG that share
one look. Nucleation draws every block. FFmpeg only scales and encodes.

```sh
export NUCLEATION_PACK=/path/to/client.jar      # or any resource pack ZIP

python3 docs/scripts/render_media.py slimestone-engine
python3 docs/scripts/render_media.py slimestone-engine --draft      # half size, quick
python3 docs/scripts/render_media.py slimestone-engine --dry-run    # only print the commands
```

It needs the `nucleation` CLI, FFmpeg and Python 3.9 or later. Files go to
`render_work/media/`, which Git ignores. Look at them, then copy what you want into
`docs/media/`.

## Shots

A shot is a JSON file in [`shots/`](shots/), or anywhere else if you pass its path.

| Shot | State |
|---|---|
| [`slimestone-engine`](shots/slimestone-engine.json) | Ready. Builds its own schematic, so it also tests the setup |
| [`teapot-screen`](shots/teapot-screen.json) | Framed for a flat 128×128 lamp wall. Needs `--schematic` |
| [`slimestone-cruiser`](shots/slimestone-cruiser.json) | Ready. The [flagship cruiser](../../research/slimestone-cruiser/README.md) flying out and back |
| [`slimestone-elevator`](shots/slimestone-elevator.json) | Ready. The [flagship elevator](../../research/slimestone-cruiser/README.md#the-elevator) going up two floors and down again |

| Key | Default | Meaning |
|---|---|---|
| `schematic` | | File to film, or a directory with one schematic per frame |
| `scene` | | Or [`nucleation scene`](../cli-scenes-and-video.md#authoring) arguments that build it |
| `size` | `[960, 540]` | Output pixels, even numbers |
| `supersample` | `2` | Render this many times larger, then scale down |
| `background` | `"#0d1117"` | Colour behind the build |
| `ticks` | `100` | Game ticks to simulate |
| `fps` | `20` | A GIF can only play at 10, 20, 25 or 50 |
| `ticks_per_frame` | `1` | 1 at 20 fps is real time; 0.5 is half speed, 10 is a time lapse |
| `hold_ms` | `[400, 800]` | Still time before and after |
| `camera` | `["0:45,35.26,1"]` | Keyframes, `TICK:YAW,PITCH,ZOOM[,PAN_X,PAN_Y,PAN_Z]` |
| `render_args` | `[]` | More [`nucleation render`](../cli-scenes-and-video.md) options, such as `--use` or `--place` |
| `poster_tick` | `0` | Tick shown in the PNG. In a directory, the frame number |
| `gif` | `{"colors": 128}` | Also `width` and `dither`. `false` skips the GIF |
| `mp4` | `{"crf": 16}` | Lower is better and larger. `false` skips the MP4 |

Change any key for one run with `--set`, for example `--set ticks=400 --set gif=false`.

## Filming the Phase 3 builds

**Teapot screen.** One recording can cover at most 500 million cells times ticks,
which is about 1,700 ticks for a 128×128 screen and less with a computer attached.
Save one schematic per displayed frame instead, cropped to the screen, and pass the
directory. Files are taken in number order, so `frame-2` comes before `frame-10`.

```sh
python3 docs/scripts/render_media.py teapot-screen --schematic teapot-frames/
```

**Cruiser.** The shot has a fixed camera on both docks. Slimestone engines cover 1 block
every 10 ticks. To follow one instead, move the camera's pan by the same distance
between two keyframes.

- Put scenery along the whole route. Blocks that fly outside the build's box can
  leave the picture.
- Author the scene in coordinates of 0 and up. Saving as `.schem` drops negative
  origins, which shifts `--place` and `--use` positions.
- A fixed camera keeps GIFs small: the engine shot is 0.3 MB with one and 6 MB with
  a moving one. Prefer the MP4 for tracking shots.

```sh
python3 docs/scripts/render_media.py slimestone-cruiser --draft
```

**Elevator.** The shot films the front. `docs/media/showcase/elevator-overview.png` is its
poster beside the same moment from behind:

```sh
python3 docs/scripts/render_media.py slimestone-elevator --out render_work/media/front
python3 docs/scripts/render_media.py slimestone-elevator --out render_work/media/back \
  --set 'camera=["0:215,28,1.1"]' --set gif=false --set mp4=false
ffmpeg -i render_work/media/front/slimestone-elevator.png \
  -i render_work/media/back/slimestone-elevator.png -filter_complex hstack elevator-overview.png
```
