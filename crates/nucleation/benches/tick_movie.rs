//! Before/after harness for simulation movies: recording a run (simulate, diff,
//! mesh) and drawing its frames.
//!
//! Every case reports best and median wall time and a hash of the result. An
//! optimization must move the times and leave the hash alone.
//!
//! ```text
//! cargo bench -p nucleation --features rendering,mc-tick --bench tick_movie
//! cargo bench ... --bench tick_movie -- capture     # substring filter
//! TICK_BENCH_ITERS=9 cargo bench ...
//! ```
//!
//! The drawing cases need a GPU adapter (a software one will do).

use nucleation::animation::{Frame, Pose};
use nucleation::meshing::{MeshConfig, MeshOutput, ResourcePackSource};
use nucleation::rendering::ticks::{Action, Playback, TickMovie, TickPlan};
use nucleation::rendering::{render_animation_stream_iter, RenderConfig};
use nucleation::UniversalSchematic;
use std::hash::{Hash, Hasher};
use std::time::Instant;

/// Wire rows on a stone floor, each driven by its own lever.
const ROWS: i32 = 16;
const WIRES: i32 = 15;

fn circuit(floor: i32, depth: i32) -> UniversalSchematic {
    let mut s = UniversalSchematic::new("tick movie bench".into());
    s.metadata.mc_version = Some(4671);
    s.fill_cuboid_str((0, 0, 0), (floor - 1, depth - 1, floor - 1), "minecraft:stone");
    for row in 0..ROWS {
        let z = row * 2;
        let mut put = |x, block: &str| {
            s.set_block_from_string(x, depth, z, block).unwrap();
        };
        put(0, "minecraft:lever[face=floor,facing=east,powered=false]");
        for x in 1..=WIRES {
            put(
                x,
                "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]",
            );
        }
        put(WIRES + 1, "minecraft:redstone_lamp[lit=false]");
    }
    s
}

/// Every lever is pulled every 20 ticks, one row after the other.
fn plan(depth: i32, ticks: u64) -> TickPlan {
    let mut actions = Vec::new();
    for start in (0..ticks).step_by(20) {
        for row in 0..ROWS {
            let tick = start + row as u64;
            if tick < ticks {
                actions.push(Action {
                    tick,
                    pos: [0, depth, row * 2],
                    state: None,
                });
            }
        }
    }
    TickPlan {
        ticks,
        actions,
        ..TickPlan::default()
    }
}

/// A real build from the repository, or `None` where the file is not there.
fn build(path: &str) -> Option<UniversalSchematic> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path);
    let Ok(bytes) = std::fs::read(&path) else {
        println!("skipped: cannot read {}", path.display());
        return None;
    };
    let manager = nucleation::formats::manager::get_manager();
    let schematic = manager.lock().unwrap().read(&bytes);
    Some(schematic.unwrap_or_else(|e| panic!("{}: {e}", path.display())))
}

/// `use` each block on its tick.
fn uses(ticks: u64, at: &[(u64, [i32; 3])]) -> TickPlan {
    let action = |&(tick, pos)| Action { tick, pos, state: None };
    TickPlan {
        ticks,
        actions: at.iter().map(action).collect(),
        ..TickPlan::default()
    }
}

/// The procedural pack plus `mib` MiB of textures no block here uses: a real
/// resource pack is mostly textures the scene does not need.
fn pack(mib: usize) -> ResourcePackSource {
    let mut pack = ResourcePackSource::builtin_procedural();
    for i in 0..mib * 16 {
        pack.add_texture(&format!("minecraft:block/unused_{i}"), 128, 128, vec![i as u8; 128 * 128 * 4])
            .unwrap();
    }
    pack
}

fn hash_of(bytes: impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

fn case(name: &str, mut run: impl FnMut() -> u64) {
    if let Some(filter) = std::env::args().skip(1).find(|a| !a.starts_with("--")) {
        if !name.contains(&filter) {
            return;
        }
    }
    let iters = std::env::var("TICK_BENCH_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5usize)
        .max(1);
    let mut times = Vec::new();
    let mut hashes = Vec::new();
    for _ in 0..iters {
        let started = Instant::now();
        hashes.push(run());
        times.push(started.elapsed().as_secs_f64() * 1e3);
    }
    times.sort_by(f64::total_cmp);
    let steady = hashes.iter().all(|h| *h == hashes[0]);
    println!(
        "{name:<28} best {:>10.2} ms  median {:>10.2} ms  {}{:016x}",
        times[0],
        times[times.len() / 2],
        if steady { "" } else { "~" },
        hashes[0]
    );
}

fn main() {
    let small = pack(0);
    let large = pack(24);

    // Recording. The movie keeps its meshes private; its report counts them.
    let record = |scene: &UniversalSchematic, plan: &TickPlan, pack: &ResourcePackSource| {
        let movie = TickMovie::capture(scene, pack, plan).unwrap();
        let world = movie.final_simulation().world().raw_states();
        hash_of(world.iter().map(|s| s.raw()).collect::<Vec<_>>())
    };
    let (scene, run) = (circuit(34, 2), plan(2, 100));
    case("capture/wires", || record(&scene, &run, &small));
    case("capture/wires_24MiB_pack", || record(&scene, &run, &large));
    // A large build around the same circuit: nearly every cell never changes.
    let (wide, long) = (circuit(96, 8), plan(8, 400));
    case("capture/big_floor_400t", || record(&wide, &long, &small));

    // Real moving machines. The cruiser flies 48 blocks, docks, and flies home.
    const CRUISER: &str = "research/slimestone-cruiser/flagship_cruiser.schem";
    let cruiser = build(CRUISER);
    let lever = [5, 8, 5];
    let leg = uses(540, &[(2, lever)]);
    let trip = uses(1094, &[(2, lever), (200, lever)]);
    if let Some(cruiser) = &cruiser {
        case("capture/cruiser_leg_540t", || record(cruiser, &leg, &small));
        case("capture/cruiser_trip_1094t", || record(cruiser, &trip, &small));
    }

    // End to end: every pixel of a short clip, through the GIF encoder.
    let config = RenderConfig {
        width: 256,
        height: 256,
        ..RenderConfig::isometric()
    };
    let movie = TickMovie::capture(&scene, &small, &run).unwrap();
    let out = std::env::temp_dir().join(format!("tick_movie_bench_{}.gif", std::process::id()));
    let playback = Playback {
        fps: 20.,
        ..Playback::default()
    };
    case("render/wires_gif_100f", || {
        movie.render_to_file(&config, &playback, &out, None).unwrap();
        hash_of(std::fs::read(&out).unwrap())
    });
    if let Some(cruiser) = &cruiser {
        // Every fourth tick of one leg.
        let movie = TickMovie::capture(cruiser, &small, &leg).unwrap();
        let playback = Playback { speed: 4., ..playback.clone() };
        case("render/cruiser_gif_135f", || {
            movie.render_to_file(&config, &playback, &out, None).unwrap();
            hash_of(std::fs::read(&out).unwrap())
        });
    }
    let _ = std::fs::remove_file(&out);

    // Drawing alone: 2048 block meshes of which a frame shows one in eight,
    // like the unused states of a long recording.
    let meshes: Vec<MeshOutput> = (0..2048)
        .map(|i| {
            let mut one = UniversalSchematic::new("one".into());
            one.set_block_str(i % 32, i / 1024, (i / 32) % 32, "minecraft:stone");
            one.to_mesh(&small, &MeshConfig::default()).unwrap()
        })
        .collect();
    let hidden = Pose {
        scale: [0.; 3],
        opacity: 0.,
        ..Pose::IDENTITY
    };
    case("render/sparse_2048_120f", || {
        let frames = (0..120u32).map(|f| Frame {
            time_ms: f as f32,
            poses: (0..2048)
                .map(|i| (i, if (i + f) % 8 == 0 { Pose::IDENTITY } else { hidden }))
                .collect(),
            camera: None,
            gizmos: Vec::new(),
            anchors: Vec::new(),
        });
        let mut hashes = Vec::new();
        render_animation_stream_iter(&meshes, frames, &config, None, |_, pixels| {
            hashes.push(hash_of(pixels));
            Ok(())
        })
        .unwrap();
        hash_of(hashes)
    });
}
