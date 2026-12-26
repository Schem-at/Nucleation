//! CLI argument handling for the shared simulation movie renderer.
use super::scene::{position, value};
use nucleation::meshing::{MeshConfig, ResourcePackSource};
use nucleation::rendering::{
    ticks::{Action, CameraKey, Playback, TickMovie, TickPlan},
    RenderConfig,
};
use nucleation::tick::TickSettleMode as SettleMode;
use std::path::PathBuf;

const HELP: &str = "nucleation render INPUT -o OUTPUT [--pack PACK.zip]\n\
  OUTPUT: .png, .gif, .mp4 (H.264), .webm (VP9 alpha), .mov (ProRes 4444)\n\
  --width 1280 --height 720 --yaw 45 --pitch 35.264 --zoom 1 --tight\n\
  --ticks 100 --tick-ms 50 --fps 60 --seed 0 --settle in-world\n\
  --use TICK:X,Y,Z              use a lever/button/note block\n\
  --place TICK:X,Y,Z=STATE      place any block; --break TICK:X,Y,Z\n\
  --camera TICK:YAW,PITCH,ZOOM[,PAN_X,PAN_Y,PAN_Z] (repeat keyframes)\n\
  --speed FACTOR --warmup TICKS --hold-start-ms MS --hold-end-ms MS\n\
  --overlay --aperture X,Y,Z:X,Y,Z --clear-ticks N --poster-tick T (PNG)\n\
  --transparent --ffmpeg PATH --origin X,Y,Z --report result.json\n\
  Actions run at tick boundaries, before stepping that tick; 0 is the start.\n\
  Positions use input schematic coordinates; pan is relative to the camera target.\n\
  Built-in procedural materials by default. MP4/WebM/MOV use FFmpeg.";

struct Options {
    input: PathBuf,
    output: PathBuf,
    pack: Option<PathBuf>,
    config: RenderConfig,
    ticks: u64,
    tick_ms: f64,
    fps: f64,
    seed: i64,
    origin: Option<[i32; 3]>,
    settle: SettleMode,
    actions: Vec<Action>,
    camera: Vec<CameraKey>,
    ffmpeg: Option<PathBuf>,
    report: Option<PathBuf>,
    video: bool,
    speed: f64,
    hold_start_ms: u32,
    hold_end_ms: u32,
    overlay: bool,
    poster_tick: Option<f64>,
    warmup: u64,
    aperture: Option<[[i32; 3]; 2]>,
    clear_ticks: u64,
}

pub(crate) fn render_main(args: impl Iterator<Item = String>) {
    let args: Vec<_> = args.collect();
    if args.iter().any(|s| s == "--help") {
        println!("{HELP}");
        return;
    }
    if let Err(error) = parse(args.into_iter()).and_then(render) {
        eprintln!("{error}");
        std::process::exit(2);
    }
}
fn number<T: std::str::FromStr>(s: &str, label: &str) -> Result<T, String> {
    s.parse().map_err(|_| format!("Invalid {label}: {s:?}"))
}
fn timed(s: &str) -> Result<(u64, [i32; 3]), String> {
    let (t, p) = s.split_once(':').ok_or("Action needs TICK:X,Y,Z")?;
    Ok((number(t, "tick")?, position(p)?))
}
fn parse(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let (mut input, mut output, mut pack) = (None, None, None);
    let mut config = RenderConfig::isometric();
    let (mut width_set, mut height_set) = (false, false);
    let (mut ticks, mut tick_ms, mut fps, mut seed) = (100u64, 50.0f64, 60.0f64, 0i64);
    let mut origin = None;
    let mut settle = SettleMode::InWorld;
    let (mut actions, mut camera) = (Vec::new(), Vec::new());
    let (mut ffmpeg, mut report) = (None, None);
    let mut video_only = false;
    let mut needs_aperture = false;
    let mut timing = false;
    let mut tight = false;
    let (mut speed, mut hold_start_ms, mut hold_end_ms, mut overlay, mut poster_tick) =
        (1.0f64, 0, 0, false, None);
    let (mut warmup, mut aperture, mut clear_ticks) = (0, None, 2);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-o" | "--out" => output = Some(PathBuf::from(value(&mut args, &arg)?)),
            "--pack" => pack = Some(PathBuf::from(value(&mut args, &arg)?)),
            "--width" => {
                config.width = number(&value(&mut args, &arg)?, "width")?;
                width_set = true;
            }
            "--height" => {
                config.height = number(&value(&mut args, &arg)?, "height")?;
                height_set = true;
            }
            "--yaw" => config.yaw = number(&value(&mut args, &arg)?, "yaw")?,
            "--pitch" => config.pitch = number(&value(&mut args, &arg)?, "pitch")?,
            "--zoom" => config.zoom = number(&value(&mut args, &arg)?, "zoom")?,
            "--tight" => tight = true,
            "--transparent" => config.background = Some([0.0; 4]),
            "--speed" => {
                timing = true;
                speed = number(&value(&mut args, &arg)?, "speed")?;
                video_only = true;
            }
            "--hold-start-ms" => {
                timing = true;
                hold_start_ms = number(&value(&mut args, &arg)?, "start hold")?;
                video_only = true;
            }
            "--hold-end-ms" => {
                timing = true;
                hold_end_ms = number(&value(&mut args, &arg)?, "end hold")?;
                video_only = true;
            }
            "--overlay" => {
                overlay = true;
                video_only = true;
            }
            "--poster-tick" => {
                poster_tick = Some(number(&value(&mut args, &arg)?, "poster tick")?);
                video_only = true;
            }
            "--warmup" => {
                warmup = number(&value(&mut args, &arg)?, "warmup")?;
                video_only = true;
            }
            "--clear-ticks" => {
                needs_aperture = true;
                clear_ticks = number(&value(&mut args, &arg)?, "clear ticks")?;
                video_only = true;
            }
            "--aperture" => {
                let bounds = value(&mut args, &arg)?;
                let (a, b) = bounds
                    .split_once(':')
                    .ok_or("--aperture needs X,Y,Z:X,Y,Z")?;
                aperture = Some([position(a)?, position(b)?]);
                video_only = true;
            }
            "--ticks" => {
                ticks = number(&value(&mut args, &arg)?, "ticks")?;
                video_only = true;
            }
            "--tick-ms" => {
                timing = true;
                tick_ms = number(&value(&mut args, &arg)?, "tick-ms")?;
                video_only = true;
            }
            "--fps" => {
                timing = true;
                fps = number(&value(&mut args, &arg)?, "fps")?;
                video_only = true;
            }
            "--seed" => {
                seed = number(&value(&mut args, &arg)?, "seed")?;
                video_only = true;
            }
            "--origin" => {
                let p = position(&value(&mut args, &arg)?)?;
                origin = Some(p);
                video_only = true;
            }
            "--settle" => {
                video_only = true;
                settle = match value(&mut args, &arg)?.as_str() {
                    "placement" => SettleMode::Placement,
                    "quiet" => SettleMode::Quiet,
                    "in-world" => SettleMode::InWorld,
                    _ => return Err("--settle must be placement, quiet, or in-world".into()),
                };
            }
            "--use" | "--break" | "--place" => {
                let v = value(&mut args, &arg)?;
                let (target, state) = if arg == "--place" {
                    let (p, s) = v.split_once('=').ok_or("--place needs TICK:X,Y,Z=STATE")?;
                    if s.is_empty() {
                        return Err("Empty block state".into());
                    }
                    (p, Some(s.to_string()))
                } else {
                    (
                        v.as_str(),
                        if arg == "--break" {
                            Some("minecraft:air".into())
                        } else {
                            None
                        },
                    )
                };
                let (tick, pos) = timed(target)?;
                actions.push(Action { tick, pos, state });
                video_only = true;
            }
            "--camera" => {
                let v = value(&mut args, &arg)?;
                let (t, xyz) = v
                    .split_once(':')
                    .ok_or("--camera needs TICK:YAW,PITCH,ZOOM[,PAN_X,PAN_Y,PAN_Z]")?;
                let v: Vec<f32> = xyz
                    .split(',')
                    .map(|s| number(s, "camera coordinate"))
                    .collect::<Result<_, _>>()?;
                if v.len() != 3 && v.len() != 6 {
                    return Err("Camera needs 3 or 6 values".into());
                }
                let mut values = [0.0; 6];
                values[..v.len()].copy_from_slice(&v);
                if !values.iter().all(|n| n.is_finite()) || values[2] <= 0.0 {
                    return Err("Camera values must be finite and zoom positive".into());
                }
                camera.push(CameraKey {
                    tick: number(t, "camera tick")?,
                    values,
                });
                video_only = true;
            }
            "--ffmpeg" => ffmpeg = Some(PathBuf::from(value(&mut args, &arg)?)),
            "--report" => report = Some(PathBuf::from(value(&mut args, &arg)?)),
            "-" => {
                if input.replace(PathBuf::from(arg)).is_some() {
                    return Err("Only one input is allowed".into());
                }
            }
            _ if arg.starts_with('-') => {
                return Err(format!("Unknown render option {arg}; see render --help"))
            }
            _ => {
                if input.replace(PathBuf::from(arg)).is_some() {
                    return Err("Only one input is allowed".into());
                }
            }
        }
    }
    let input = input.ok_or("render requires INPUT; see render --help")?;
    let output = output.ok_or("render requires -o OUTPUT")?;
    let ext = output
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let video = match ext.as_str() {
        "mp4" | "webm" | "mov" | "gif" => true,
        "png" => poster_tick.is_some(),
        _ if super::io::is_stdio(&output) => false,
        _ => return Err("Output must be .png, .gif, .mp4, .webm or .mov".into()),
    };
    if needs_aperture && aperture.is_none() {
        return Err("--clear-ticks requires --aperture".into());
    }
    if timing && ext == "png" {
        return Err("Playback timing does not apply to a PNG".into());
    }
    if ffmpeg.is_some() && matches!(ext.as_str(), "gif" | "png") {
        return Err("FFmpeg applies only to MP4, WebM and MOV".into());
    }
    if video {
        if !width_set {
            config.width = 1280;
        }
        if !height_set {
            config.height = 720;
        }
        config.sphere_fit = !tight;
    }
    if !video && (video_only || report.is_some() || ffmpeg.is_some()) {
        return Err(
            "Simulation, camera animation, reports and FFmpeg options require video output".into(),
        );
    }
    if config.width == 0 || config.height == 0 || config.width > 8192 || config.height > 8192 {
        return Err("Dimensions must be in 1..8192".into());
    }
    if ![config.yaw, config.pitch, config.zoom]
        .iter()
        .all(|x| x.is_finite())
        || config.zoom <= 0.0
    {
        return Err("Camera values must be finite and zoom positive".into());
    }
    if ticks == 0
        || ticks > 100_000
        || !tick_ms.is_finite()
        || tick_ms <= 0.0
        || !fps.is_finite()
        || !(1.0..=240.0).contains(&fps)
    {
        return Err("Use 1..100000 ticks, positive finite tick-ms and 1..240 fps".into());
    }
    if !speed.is_finite()
        || speed <= 0.
        || warmup > 100_000
        || (aperture.is_some() && !(1..=ticks).contains(&clear_ticks))
    {
        return Err("Invalid speed, warmup or clearance interval".into());
    }
    if poster_tick
        .is_some_and(|t: f64| ext != "png" || !t.is_finite() || t < 0. || t > ticks as f64)
    {
        return Err("--poster-tick needs a PNG and a time within the run".into());
    }
    if poster_tick.is_none()
        && ((ticks as f64 * tick_ms / speed + f64::from(hold_start_ms) + f64::from(hold_end_ms))
            * fps
            / 1000.0)
            .ceil()
            > 200_000.0
    {
        return Err("Video exceeds 200000 frames; shorten the run or lower fps".into());
    }
    if actions.iter().any(|a| a.tick >= ticks) {
        return Err("Actions must precede the end tick".into());
    }
    actions.sort_by_key(|a| a.tick); // stable: preserve CLI order within a tick
    camera.sort_by_key(|c| c.tick);
    if camera.iter().any(|c| c.tick > ticks) || camera.windows(2).any(|w| w[0].tick == w[1].tick) {
        return Err("Camera ticks must be unique and within the run".into());
    }
    if camera.first().is_some_and(|c| c.tick != 0) {
        camera.insert(
            0,
            CameraKey {
                tick: 0,
                values: [config.yaw, config.pitch, config.zoom, 0.0, 0.0, 0.0],
            },
        );
    }
    if ext == "mp4"
        && (!config.width.is_multiple_of(2) || !config.height.is_multiple_of(2) || config.background.is_some())
    {
        return Err(
            "H.264 requires even dimensions and opaque output; use WebM/MOV for transparency"
                .into(),
        );
    }
    let pack = pack.or_else(|| std::env::var_os("NUCLEATION_PACK").map(PathBuf::from));
    if report.as_deref().is_some_and(super::io::is_stdio) {
        return Err("Report needs a separate file path".into());
    }
    // Compare canonical parents for destinations which do not exist yet.
    // For existing files compare device and inode too, including hard links.
    let same = |a: &std::path::Path, b: &std::path::Path| {
        if super::io::is_stdio(a) || super::io::is_stdio(b) {
            return false;
        }
        #[cfg(unix)]
        if let (Ok(x), Ok(y)) = (a.metadata(), b.metadata()) {
            use std::os::unix::fs::MetadataExt;
            return (x.dev(), x.ino()) == (y.dev(), y.ino());
        }
        let resolved = |p: &std::path::Path| {
            p.canonicalize()
                .ok()
                .or_else(|| {
                    let parent = p.parent()?.join(".").canonicalize().ok()?;
                    Some(parent.join(p.file_name()?))
                })
                .unwrap_or_else(|| p.to_owned())
        };
        resolved(a) == resolved(b)
    };
    for source in std::iter::once(&input).chain(pack.iter()) {
        if same(source, &output) || report.as_ref().is_some_and(|p| same(p, source)) {
            return Err("Input, pack and outputs must use different files".into());
        }
    }
    if report.as_ref().is_some_and(|p| same(p, &output)) {
        return Err("Report needs a separate file path".into());
    }
    Ok(Options {
        input,
        output,
        pack,
        config,
        ticks,
        tick_ms,
        fps,
        seed,
        origin,
        settle,
        actions,
        camera,
        ffmpeg,
        report,
        video,
        speed,
        hold_start_ms,
        hold_end_ms,
        overlay,
        poster_tick,
        warmup,
        aperture,
        clear_ticks,
    })
}

fn render(o: Options) -> Result<(), String> {
    let source = super::scene::load(&o.input)?;
    let pack = if let Some(path) = o.pack {
        ResourcePackSource::from_bytes_with_builtin_fallback(
            &std::fs::read(path).map_err(|e| e.to_string())?,
        )
        .map_err(|e| format!("Loading pack: {e}"))?
    } else {
        ResourcePackSource::builtin_procedural()
    };
    if !o.video {
        let mesh = source
            .to_mesh(&pack, &MeshConfig::default())
            .map_err(|e| format!("Meshing: {e:?}"))?;
        let bytes = nucleation::rendering::render_meshes_png(&[mesh], &o.config, None)
            .map_err(|e| e.to_string())?;
        super::io::write_output(&o.output, &bytes)?;
        super::io::status(
            &format!(
                "Rendered {} -> {}",
                o.input.display(),
                super::io::display_out(&o.output)
            ),
            super::io::is_stdio(&o.output),
        );
        return Ok(());
    }
    let plan = TickPlan {
        ticks: o.ticks,
        warmup: o.warmup,
        origin: o.origin,
        seed: o.seed,
        settle: o.settle,
        actions: o.actions,
        aperture: o.aperture,
        clear_ticks: o.clear_ticks,
        ..TickPlan::default()
    };
    let playback = Playback {
        fps: o.fps,
        tick_ms: o.tick_ms,
        speed: o.speed,
        hold_start_ms: o.hold_start_ms,
        hold_end_ms: o.hold_end_ms,
        camera: o.camera,
        overlay: o.overlay,
        poster_tick: o.poster_tick,
    };
    let movie = TickMovie::capture(&source, &pack, &plan)?;
    let report = movie.render_to_file(&o.config, &playback, &o.output, o.ffmpeg.as_deref())?;
    if let Some(path) = o.report {
        let offset = movie.input_origin();
        let sim = movie.final_simulation();
        let mut data = serde_json::to_value(&report).map_err(|e| e.to_string())?;
        let blocks: Vec<_> = sim
            .world()
            .iter_non_air()
            .map(|(p, s)| {
                serde_json::json!({
                    "pos":[p.x+offset[0],p.y+offset[1],p.z+offset[2]],
                    "state":sim.registry().descriptor(s)
                })
            })
            .collect();
        data["final_blocks"] = serde_json::Value::Array(blocks);
        super::io::write_output(
            path.as_path(),
            &serde_json::to_vec_pretty(&data).map_err(|e| e.to_string())?,
        )?;
    }
    println!(
        "Rendered {} frames -> {}",
        report.frames,
        o.output.display()
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pack_free_gif_and_simulated_poster() {
        let parse_args = |args: &[&str]| parse(args.iter().map(|s| s.to_string()));
        let gif = parse_args(&[
            "x.schem",
            "-o",
            "y.gif",
            "--overlay",
            "--aperture",
            "0,0,1:2,3,1",
            "--speed",
            "2",
        ])
        .unwrap();
        assert!(gif.overlay && gif.video);
        assert_eq!(gif.speed, 2.);
        let poster = parse_args(&["x.schem", "-o", "y.png", "--poster-tick", "3.5"]).unwrap();
        assert_eq!(poster.poster_tick, Some(3.5));
        assert!(parse_args(&["x.schem", "-o", "y.gif", "--speed", "0"]).is_err());
    }
    fn options(extra: &[&str]) -> Options {
        let mut args = vec!["scene.litematic", "-o", "out.mp4", "--pack", "pack.zip"];
        args.extend_from_slice(extra);
        parse(args.into_iter().map(str::to_string)).unwrap()
    }
    #[test]
    fn same_tick_actions_keep_cli_order_and_invalid_controls_fail() {
        assert!(
            parse(
                ["-", "-o", "-", "--pack", "pack.zip"]
                    .into_iter()
                    .map(str::to_string)
            )
            .is_ok(),
            "stdin and stdout are distinct streams"
        );
        let o = options(&[
            "--place",
            "10:0,0,0=minecraft:stone",
            "--use",
            "10:0,0,0",
            "--break",
            "10:0,0,0",
        ]);
        assert_eq!(o.actions[0].state.as_deref(), Some("minecraft:stone"));
        assert!(o.actions[1].state.is_none());
        assert_eq!(o.actions[2].state.as_deref(), Some("minecraft:air"));
        for extra in [
            vec!["--report", "./pack.zip"],
            vec!["--report", "./out.mp4"],
            vec!["--clear-ticks", "2"],
            vec!["--ticks", "0"],
            vec!["--fps", "NaN"],
            vec!["--camera", "0:45,30,0"],
            vec!["--camera", "0:0,30,1", "--camera", "0:90,30,1"],
            vec!["--use", "100:0,0,0"],
            vec!["--bogus"],
        ] {
            let mut a = vec!["scene.litematic", "-o", "out.mp4", "--pack", "pack.zip"];
            a.extend(extra);
            assert!(parse(a.into_iter().map(str::to_string)).is_err());
        }
    }
}
