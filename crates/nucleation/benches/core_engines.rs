//! Deterministic before/after harness for the core engines: SDF, voxelizer,
//! meshing, schematic I/O, transforms, autostack, diff and palette matching.
//!
//! Every case reports best and median wall time, peak live heap above the
//! case's own input, allocation count, and a hash of the result. The hash is
//! the point: an optimization must move the first columns and leave the last
//! one alone. A `~` before the hash means the result differed between
//! iterations of the same run (nondeterministic output).
//!
//! ```text
//! cargo bench -p nucleation --features voxelize,meshing --bench core_engines
//! cargo bench ... --bench core_engines -- diff autostack     # substring filter
//! CORE_BENCH_ITERS=9 CORE_BENCH_OUT=before.tsv cargo bench ...
//! ```

use nucleation::blockpedia::ExtendedColorData;
use nucleation::building::{BlockPalette, BuildingTool, LinearGradientBrush, SolidBrush, Sphere};
use nucleation::diff::{diff, diff_identity, DiffSpec};
use nucleation::fingerprint::{fingerprint, FingerprintSpec};
use nucleation::sdf::{Channel, Field, Material, SdfLimits, VoxelPipeline};
use nucleation::{BlockState, UniversalSchematic};
use std::alloc::{GlobalAlloc, Layout, System};
use std::hash::{Hash, Hasher};
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static COUNT: AtomicUsize = AtomicUsize::new(0);

fn grew(by: usize) {
    let live = LIVE.fetch_add(by, Relaxed) + by;
    PEAK.fetch_max(live, Relaxed);
    COUNT.fetch_add(1, Relaxed);
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        grew(l.size());
        System.alloc(l)
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        grew(l.size());
        System.alloc_zeroed(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Relaxed);
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        LIVE.fetch_sub(l.size(), Relaxed);
        grew(new);
        System.realloc(p, l, new)
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

struct Runner {
    filters: Vec<String>,
    iters: usize,
    rows: Vec<String>,
}

impl Runner {
    /// Time `run` over a fresh `setup()` each iteration; `digest` is untimed.
    fn case<I, O>(
        &mut self,
        name: &str,
        setup: impl Fn() -> I,
        run: impl Fn(&mut I) -> O,
        digest: impl Fn(&O, &I) -> u64,
    ) {
        if !self.filters.is_empty() && !self.filters.iter().any(|f| name.contains(f.as_str())) {
            return;
        }
        let (mut times, mut hash, mut stable) = (Vec::new(), None, true);
        let (mut peak, mut count) = (usize::MAX, usize::MAX);
        for _ in 0..self.iters {
            let mut input = setup();
            let base = LIVE.load(Relaxed);
            PEAK.store(base, Relaxed);
            let c0 = COUNT.load(Relaxed);
            let t = Instant::now();
            let out = black_box(run(black_box(&mut input)));
            times.push(t.elapsed().as_secs_f64() * 1e3);
            count = count.min(COUNT.load(Relaxed) - c0);
            peak = peak.min(PEAK.load(Relaxed).saturating_sub(base));
            let h = digest(&out, &input);
            stable &= *hash.get_or_insert(h) == h;
        }
        times.sort_by(f64::total_cmp);
        let row = format!(
            "{name}\t{:.3}\t{:.3}\t{:.2}\t{count}\t{}{:016x}",
            times[0],
            times[times.len() / 2],
            peak as f64 / (1 << 20) as f64,
            if stable { "" } else { "~" },
            hash.unwrap()
        );
        println!("{row}");
        self.rows.push(row);
    }
}

fn hash_of(value: impl Hash) -> u64 {
    let mut h = rustc_hash::FxHasher::default();
    value.hash(&mut h);
    h.finish()
}

/// Content hash: position + state of every cell, plus entity counts. Independent
/// of palette order and storage layout.
fn digest(s: &UniversalSchematic) -> u64 {
    let mut acc = 0u64;
    let mut names: std::collections::HashMap<*const BlockState, u64> = Default::default();
    for (p, b) in s.iter_blocks() {
        let state = *names.entry(b as *const _).or_insert_with(|| hash_of(b.to_string()));
        if matches!(b.get_name(), "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air") {
            continue;
        }
        acc = acc.wrapping_add(hash_of((p.x, p.y, p.z, state)));
    }
    hash_of((
        acc,
        s.get_block_entities_as_list().len(),
        s.get_entities_as_list().len(),
    ))
}

/// Palette order as well: catches nondeterministic palettes.
fn digest_ordered(s: &UniversalSchematic) -> u64 {
    let palette: Vec<String> = s.get_default_region_palette().iter().map(|b| b.to_string()).collect();
    hash_of((digest(s), palette))
}

fn mix(x: i32, y: i32, z: i32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1)
        ^ (y as u32).wrapping_mul(0x85EB_CA77)
        ^ (z as u32).wrapping_mul(0xC2B2_AE3D);
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h ^ (h >> 13)
}

/// Rolling terrain, layered like a build: solid ground, varied surface,
/// scattered stateful blocks. `n`×`h`×`n`.
fn terrain(n: i32, h: i32) -> UniversalSchematic {
    let mut s = UniversalSchematic::new("terrain".into());
    s.ensure_bounds((0, 0, 0), (n - 1, h - 1, n - 1));
    let b = |name: &str| BlockState::new(name);
    let ground = [b("minecraft:stone"), b("minecraft:andesite"), b("minecraft:diorite"), b("minecraft:coal_ore")];
    let (dirt, grass) = (b("minecraft:dirt"), b("minecraft:grass_block").with_property("snowy", "false"));
    let deco: Vec<BlockState> = ["north", "south", "east", "west"]
        .iter()
        .flat_map(|f| {
            [
                b("minecraft:oak_stairs")
                    .with_property("facing", *f)
                    .with_property("half", "bottom")
                    .with_property("shape", "straight")
                    .with_property("waterlogged", "false"),
                b("minecraft:repeater")
                    .with_property("facing", *f)
                    .with_property("delay", "1")
                    .with_property("locked", "false")
                    .with_property("powered", "false"),
            ]
        })
        .chain([b("minecraft:glass"), b("minecraft:oak_leaves").with_property("persistent", "true")])
        .collect();
    for z in 0..n {
        for x in 0..n {
            let (fx, fz) = (x as f32 * 0.07, z as f32 * 0.05);
            let top = ((fx.sin() + fz.cos() + (fx * 0.4 + fz).sin()) * h as f32 * 0.12 + h as f32 * 0.5) as i32;
            let top = top.clamp(4, h - 2);
            for y in 0..top {
                let r = mix(x, y, z);
                let block = if y + 1 == top {
                    &grass
                } else if y + 4 > top {
                    &dirt
                } else if r.is_multiple_of(11) {
                    &ground[1 + (r / 11) as usize % 3]
                } else {
                    &ground[0]
                };
                s.set_block(x, y, z, block);
            }
            let r = mix(x, 999, z);
            if r.is_multiple_of(7) {
                s.set_block(x, top, z, &deco[(r / 7) as usize % deco.len()]);
            }
        }
    }
    s
}

/// A memory-array-like build: a 4×5×6 stateful cell tiled `nx`×`ny`, plus a head.
fn tiled(nx: i32, ny: i32) -> UniversalSchematic {
    let mut s = UniversalSchematic::new("tiled".into());
    let names = ["minecraft:stone", "minecraft:redstone_wire", "minecraft:repeater", "minecraft:glass", "minecraft:redstone_torch"];
    for i in 0..nx {
        for j in 0..ny {
            for (x, y, z) in (0..4).flat_map(|x| (0..5).flat_map(move |y| (0..6).map(move |z| (x, y, z)))) {
                let r = mix(x, y, z);
                if r % 5 < 3 {
                    let block = BlockState::new(names[(r / 5) as usize % names.len()]);
                    s.set_block(x + i * 4 + 3, y + j * 5, z, &block);
                }
            }
        }
    }
    for y in 0..ny * 5 {
        s.set_block(0, y, 0, &BlockState::new("minecraft:gold_block"));
    }
    s
}

fn blob(r: f32) -> Field {
    let half = r * 0.65;
    let bx = Field::box_shape([half; 3], r * 0.05).unwrap().translate([r * 0.85, r * 0.2, 0.0]).unwrap();
    Field::sphere(r).unwrap().smooth_union(&bx, (r * 0.12).max(2.0)).unwrap()
}

/// `n` scattered spheres under a balanced union: the many-primitive CSG scene.
fn scatter(n: i32) -> Field {
    let mut fields: Vec<Field> = (0..n)
        .map(|i| {
            let c = |k: i32| (mix(i, k, 7) % 160) as f32 - 80.0;
            let r = 4.0 + (mix(i, 3, 9) % 6) as f32;
            Field::sphere(r).unwrap().translate([c(0), c(1), c(2)]).unwrap()
        })
        .collect();
    while fields.len() > 1 {
        fields = fields
            .chunks(2)
            .map(|p| if p.len() == 2 { p[0].union(&p[1]) } else { p[0].clone() })
            .collect();
    }
    fields.pop().unwrap()
}

fn voxelized(field: Field, material: Material) -> UniversalSchematic {
    VoxelPipeline::new(field, material)
        .to_schematic_with_limits(None, "bench", SdfLimits::unlimited())
        .unwrap()
}

fn colors(n: u32) -> Vec<ExtendedColorData> {
    (0..n)
        .map(|i| {
            let r = mix(i as i32, 1, 2);
            ExtendedColorData::from_rgb(r as u8, (r >> 8) as u8, (r >> 16) as u8)
        })
        .collect()
}

fn sample(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/samples/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn sdf_cases(r: &mut Runner) {
    let stone = || Material::solid("minecraft:stone");
    let out = |o: &UniversalSchematic, _: &()| digest(o);
    r.case("sdf/solid_r100", || (), |_| voxelized(blob(100.0), stone()), out);
    r.case("sdf/noise_r64", || (), |_| {
        let noise = Field::perlin_fbm3(0.05, 42, 3).unwrap();
        voxelized(blob(64.0).displace(&noise, 4.0).unwrap(), stone())
    }, out);
    r.case("sdf/scatter_300", || (), |_| voxelized(scatter(300), stone()), out);
    r.case("sdf/ramp_r100", || (), |_| {
        let blocks = ["deepslate", "stone", "andesite", "diorite", "snow_block"]
            .map(|b| BlockState::new(format!("minecraft:{b}")))
            .to_vec();
        voxelized(blob(100.0), Material::channel_ramp(Channel::WorldY, -100.0, 100.0, blocks, true).unwrap())
    }, out);
}

fn palette_cases(r: &mut Runner) {
    let palettes = [("all", BlockPalette::new_all()), ("concrete", BlockPalette::new_concrete())];
    for (name, palette) in &palettes {
        r.case(&format!("palette/closest_{name}_20k"), || colors(20_000), |c| {
            c.iter().map(|c| palette.find_closest_index(c)).collect::<Vec<_>>()
        }, |o, _| hash_of(o));
        let dithered = palette.dithered();
        r.case(&format!("palette/dither_{name}_20k"), || colors(20_000), |c| {
            c.iter().enumerate().map(|(i, c)| dithered.snap_index(c, i as i32, 0, 0)).collect::<Vec<_>>()
        }, |o, _| hash_of(o));
    }
    r.case("palette/build_all", || (), |_| BlockPalette::new_all(), |o, _| {
        hash_of(o.block_ids().collect::<Vec<_>>())
    });
    r.case("building/solid_sphere_r48", || UniversalSchematic::new("b".into()), |s| {
        BuildingTool::new(s).fill(&Sphere::new((0, 0, 0), 48.0), &SolidBrush::new(BlockState::new("minecraft:stone")));
    }, |_, s| digest(s));
    r.case("building/gradient_sphere_r32", || UniversalSchematic::new("b".into()), |s| {
        let brush = LinearGradientBrush::new((-32, -32, -32), (200, 40, 20), (32, 32, 32), (20, 80, 220));
        BuildingTool::new(s).fill(&Sphere::new((0, 0, 0), 32.0), &brush);
    }, |_, s| digest(s));
}

fn format_cases(r: &mut Runner) {
    use nucleation::formats::{litematic, mcstructure, schematic, snapshot, structure_nbt, structure_snbt, world};
    type Encode = fn(&UniversalSchematic) -> Vec<u8>;
    type Decode = fn(&[u8]) -> UniversalSchematic;
    let codecs: [(&str, Encode, Decode); 6] = [
        ("schem", |s| schematic::to_schematic(s).unwrap(), |d| schematic::from_schematic(d).unwrap()),
        ("litematic", |s| litematic::to_litematic(s).unwrap(), |d| litematic::from_litematic(d).unwrap()),
        ("snapshot", |s| snapshot::to_snapshot(s).unwrap(), |d| snapshot::from_snapshot(d).unwrap()),
        ("mcstructure", |s| mcstructure::to_mcstructure(s).unwrap(), |d| mcstructure::from_mcstructure(d).unwrap()),
        ("structure_nbt", |s| structure_nbt::to_structure_nbt(s).unwrap(), |d| structure_nbt::from_structure_nbt(d).unwrap()),
        ("structure_snbt", |s| structure_snbt::to_structure_snbt(s).unwrap(), |d| structure_snbt::from_structure_snbt(d).unwrap()),
    ];
    let big = terrain(192, 96);
    let small = terrain(64, 48);
    for (name, encode, decode) in codecs {
        let src = if name.starts_with("structure") { &small } else { &big };
        // The encoded bytes carry timestamps in some formats: hash the round trip.
        r.case(&format!("io/{name}_encode"), || (), |_| encode(src), |o, _| digest(&decode(o)));
        let bytes = encode(src);
        r.case(&format!("io/{name}_decode"), || (), |_| decode(&bytes), |o, _| digest_ordered(o));
    }
    r.case("io/world_encode", || (), |_| world::to_world(&big, None).unwrap(), |o, _| {
        let mut regions: Vec<_> = o.iter().filter(|(k, _)| k.contains("region")).collect();
        regions.sort();
        hash_of(regions)
    });
    let zip = world::to_world_zip(&big, None).unwrap();
    r.case("io/world_decode", || (), |_| world::from_world_zip(&zip).unwrap(), |o, _| digest(o));
    for file in ["gol.litematic", "door_plot.litematic", "storage_thingy.litematic"] {
        let bytes = sample(file);
        r.case(&format!("io/sample_{file}"), || (), |_| litematic::from_litematic(&bytes).unwrap(), |o, _| digest(o));
    }
    let bytes = sample("large_schematic.schem");
    r.case("io/sample_large_schematic.schem", || (), |_| schematic::from_schematic(&bytes).unwrap(), |o, _| digest(o));
}

fn schematic_cases(r: &mut Runner) {
    let src = terrain(192, 96);
    let own = || src.clone();
    let after = |_: &(), s: &UniversalSchematic| digest(s);
    r.case("schem/rotate_y90", own, |s| s.rotate_y(90).unwrap(), after);
    r.case("schem/rotate_x90", own, |s| s.rotate_x(90).unwrap(), after);
    r.case("schem/flip_x", own, |s| s.flip_x(), after);
    r.case("schem/stack4", || (), |_| terrain(64, 48).stack(4, 'x', 0).unwrap(), |o, _| digest(o));
    r.case("schem/merged_region", || (), |_| src.get_merged_region(), |o, _| o.count_blocks() as u64);
    r.case("schem/count_types", || (), |_| src.count_block_types(), |o, _| {
        let mut v: Vec<_> = o.iter().map(|(b, n)| (b.to_string(), *n)).collect();
        v.sort();
        hash_of(v)
    });
    r.case("schem/iter_blocks", || (), |_| {
        src.iter_blocks().fold(0u64, |a, (p, b)| a.wrapping_add((p.x ^ p.y ^ p.z) as u64 + b.name.len() as u64))
    }, |o, _| *o);
    r.case("schem/set_block_str", || UniversalSchematic::new("s".into()), |s| {
        for i in 0..200_000 {
            let id = if i % 3 == 0 { "minecraft:oak_stairs[facing=east,half=top]" } else { "minecraft:stone" };
            s.set_block_str(i % 100, i / 10_000, i / 100 % 100, id);
        }
    }, |_, s| digest(s));
    r.case("schem/redstone_connectivity", || (), |_| {
        let mut s = tiled(30, 12);
        s.fix_redstone_connectivity();
        s
    }, |o, _| digest(o));
}

fn analysis_cases(r: &mut Runner) {
    use nucleation::autostack::{detect_structures, detect_structures_json, resize_1d, resize_2d};
    let array = tiled(40, 16);
    r.case("autostack/detect", || (), |_| detect_structures_json(&array), |o, _| hash_of(o));
    r.case("autostack/resize_1d", || (), |_| resize_1d(&array, [4, 0, 0], 80).unwrap(), |o, _| digest_ordered(o));
    r.case("autostack/resize_2d", || (), |_| resize_2d(&array, [4, 0, 0], [0, 5, 0], 60, 24).unwrap(), |o, _| {
        digest_ordered(o)
    });
    let land = terrain(96, 64);
    r.case("autostack/detect_terrain", || (), |_| detect_structures(&land).len(), |o, _| *o as u64);

    let mut edited = terrain(96, 64);
    for i in 0..500 {
        let h = mix(i, 5, 5);
        edited.set_block((h % 96) as i32, (h / 96 % 40) as i32, (h / 5000 % 96) as i32, &BlockState::new("minecraft:bricks"));
    }
    let exact = DiffSpec::from_preset(FingerprintSpec::exact());
    r.case("diff/identity", || (), |_| diff_identity(&land, &edited, &exact), |o, _| hash_of(o.to_json()));
    r.case("diff/aligned", || (), |_| diff(&land, &edited, &exact), |o, _| hash_of(o.to_json()));
    let array_big = tiled(60, 16);
    let structural = DiffSpec::from_preset(FingerprintSpec::structural());
    r.case("diff/structural_rotations", || (), |_| diff(&array, &array_big, &structural), |o, _| hash_of(o.to_json()));
    for preset in ["exact", "structural"] {
        let spec = FingerprintSpec::from_preset(preset).unwrap();
        r.case(&format!("fingerprint/{preset}"), || (), |_| fingerprint(&land, &spec), |o, _| hash_of(o));
    }
}

#[cfg(feature = "voxelize")]
fn voxelize_cases(r: &mut Runner) {
    use nucleation::voxelize::{test_meshes::uv_sphere_obj, voxelize_textured, MeshModel, MeshShape};
    let sphere = |stacks, size| {
        let mut m = MeshModel::from_obj_str(&uv_sphere_obj(stacks, stacks)).unwrap();
        m.fit(size);
        MeshShape::new(m)
    };
    let solid = |shape: &mut MeshShape| {
        let mut s = UniversalSchematic::new("v".into());
        BuildingTool::new(&mut s).fill(shape, &SolidBrush::new(BlockState::new("minecraft:stone")));
        s
    };
    r.case("voxelize/solid_5k_128", || sphere(50, 128.0), solid, |o, _| digest(o));
    r.case("voxelize/solid_80k_128", || sphere(200, 128.0), solid, |o, _| digest(o));
    r.case("voxelize/shell_5k_128", || sphere(50, 128.0).with_surface_shell(1.0), solid, |o, _| digest(o));
    r.case("voxelize/bvh_80k", || uv_sphere_obj(200, 200), |obj| {
        MeshShape::new(MeshModel::from_obj_str(obj).unwrap()).triangle_count()
    }, |o, _| *o as u64);
    let palette = BlockPalette::new_all();
    r.case("voxelize/textured_96", || {
        let mut m = MeshModel::from_glb_bytes(&sample("BoxTextured.glb")).unwrap();
        m.fit(96.0);
        MeshShape::new(m)
    }, |shape| voxelize_textured(shape, &palette, "v"), |o, _| digest_ordered(o));
}

#[cfg(feature = "meshing")]
fn meshing_cases(r: &mut Runner) {
    use nucleation::meshing::{cache, MeshConfig, MeshOutput, ResourcePackSource};
    let pack = ResourcePackSource::builtin_procedural();
    let src = terrain(96, 64);
    let mesh_digest = |m: &MeshOutput| {
        [&m.opaque, &m.cutout, &m.transparent].iter().fold(0u64, |acc, l| {
            let bits: Vec<u32> = l.positions.iter().flatten().chain(l.uvs.iter().flatten()).chain(l.colors.iter().flatten()).map(|f| f.to_bits()).collect();
            hash_of((acc, bits, &l.indices))
        })
    };
    let chunk_digest = |v: &Vec<MeshOutput>| {
        v.iter().fold(0u64, |a, m| a.wrapping_add(hash_of((m.chunk_coord, mesh_digest(m)))))
    };
    let cfg = MeshConfig::default();
    let greedy = MeshConfig::default().with_greedy_meshing(true);
    r.case("mesh/pack_build", || (), |_| ResourcePackSource::builtin_procedural().stats().texture_count, |o, _| *o as u64);
    r.case("mesh/full", || (), |_| src.to_mesh(&pack, &cfg).unwrap(), |o, _| mesh_digest(o));
    r.case("mesh/greedy", || (), |_| src.to_mesh(&pack, &greedy).unwrap(), |o, _| mesh_digest(o));
    let chunks = || src.mesh_by_chunk(&pack, &cfg).unwrap().meshes.into_values().collect::<Vec<_>>();
    r.case("mesh/by_chunk", || (), |_| chunks(), |o, _| chunk_digest(o));
    let world = terrain(192, 96);
    r.case("mesh/compact_stream", || (), |_| {
        let stream = nucleation::meshing::surface_chunks::stream_compact_chunks(&world, &pack, &cfg, 1).unwrap();
        stream.map(|b| b.unwrap()).collect::<Vec<_>>()
    }, |o, _| {
        o.iter().fold(0, |acc, c| {
            let layers = [&c.opaque, &c.cutout, &c.transparent];
            let bytes: Vec<_> = layers.iter().flat_map(|l| l.iter()).map(|b| (b.vertex_bytes(), b.index_bytes())).collect();
            hash_of((acc, c.origin.map(f32::to_bits), bytes))
        })
    });
    // A pack the size of vanilla's: about a thousand textures and models.
    let mut vanilla = ResourcePackSource::builtin_procedural();
    for i in 0..1000 {
        let pixels = (0..16 * 16 * 4).map(|p| mix(i, p, 0) as u8).collect();
        vanilla.add_texture(&format!("minecraft:block/filler_{i}"), 16, 16, pixels).unwrap();
        let model = format!(r#"{{"parent":"minecraft:block/cube_all","textures":{{"all":"minecraft:block/filler_{i}"}}}}"#);
        vanilla.add_model_json(&format!("minecraft:block/filler_{i}"), &model).unwrap();
    }
    r.case("mesh/by_chunk_vanilla_pack", || (), |_| {
        src.mesh_by_chunk(&vanilla, &cfg).unwrap().meshes.into_values().collect::<Vec<_>>()
    }, |o, _| chunk_digest(o));
    r.case("mesh/chunk_iter_vanilla_pack", || (), |_| {
        src.mesh_chunks(&vanilla, &cfg, 32).map(|m| m.unwrap()).collect::<Vec<_>>()
    }, |o, _| chunk_digest(o));
    r.case("mesh/chunks_parallel_32", || (), |_| src.mesh_chunks_parallel(&pack, &cfg, 32, 8).unwrap(), |o, _| chunk_digest(o));
    let small = terrain(32, 32);
    let layers = nucleation::animation::BuildAnimator::from_schematic(&small, nucleation::animation::Grouping::Layer(nucleation::animation::Axis::Y));
    r.case("mesh/groups_by_layer", || (), |_| small.mesh_groups(&pack, &cfg, layers.groups()).unwrap(), |o, _| {
        o.iter().fold(0, |acc, m| hash_of((acc, mesh_digest(m))))
    });
    let mut meshes = chunks();
    meshes.sort_by_key(|m| m.chunk_coord);
    r.case("mesh/cache_write", || (), |_| cache::serialize_meshes(&meshes), |o, _| hash_of(o));
    let bytes = cache::serialize_meshes(&meshes);
    r.case("mesh/cache_read", || (), |_| cache::deserialize_meshes(&bytes).unwrap(), |o, _| chunk_digest(o));
}

fn main() {
    let env = |k: &str| std::env::var(k).ok();
    let mut r = Runner {
        filters: std::env::args().skip(1).filter(|a| !a.starts_with('-')).collect(),
        iters: env("CORE_BENCH_ITERS").and_then(|v| v.parse().ok()).unwrap_or(5).max(1),
        rows: vec!["case\tbest_ms\tmedian_ms\tpeak_mib\tallocs\thash".into()],
    };
    println!("{}", r.rows[0]);
    sdf_cases(&mut r);
    palette_cases(&mut r);
    format_cases(&mut r);
    schematic_cases(&mut r);
    analysis_cases(&mut r);
    #[cfg(feature = "voxelize")]
    voxelize_cases(&mut r);
    #[cfg(feature = "meshing")]
    meshing_cases(&mut r);
    if let Some(path) = env("CORE_BENCH_OUT") {
        std::fs::write(path, r.rows.join("\n") + "\n").unwrap();
    }
}
