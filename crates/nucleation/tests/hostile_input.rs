//! Broken, truncated and lying files against every reader, and broken signs against Insign.
//!
//! Compressed samples are damaged after decompression and compressed again: damage to the
//! file itself would mostly stop at the gzip checksum and never reach a parser.

use std::io::{Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

use nucleation::block_entity::BlockEntity;
use nucleation::formats::limits::DecodeLimits;
use nucleation::formats::manager::get_manager;
use nucleation::formats::{
    anvil, classic_schematic, litematic, mcstructure, schematic, snapshot, structure_nbt,
    structure_snbt, world, world_stream::WorldSource,
};
use nucleation::{BlockState, UniversalSchematic};

/// Small enough that a file claiming to be enormous costs nothing.
fn limits() -> DecodeLimits {
    DecodeLimits {
        max_input_bytes: 1024 * 1024,
        max_decompressed_bytes: 4 * 1024 * 1024,
        max_dimension: 512,
        max_volume: 4 * 1024 * 1024,
        max_regions: 128,
        max_palette_entries: 16_384,
        max_entities: 16_384,
        max_block_entities: 65_536,
        max_nbt_depth: 32,
        max_nbt_string_bytes: 64 * 1024,
        max_nbt_collection_items: 1_000_000,
        max_nbt_nodes: 1_000_000,
    }
}

/// Repeatable randomness.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % n.max(1) as u64) as usize
    }

    /// One to four edits of the kinds that break parsers: a flipped byte, a length or
    /// coordinate at its extreme, a missing end, a repeated or missing part.
    fn damage(&mut self, whole: &[u8]) -> Vec<u8> {
        const EXTREMES: [i64; 8] = [
            0,
            -1,
            i32::MAX as i64,
            i32::MIN as i64,
            i16::MIN as i64,
            i64::MAX,
            i64::MIN,
            1 << 24,
        ];
        let mut bytes = whole.to_vec();
        for _ in 0..=self.below(4) {
            if bytes.is_empty() {
                break;
            }
            let at = self.below(bytes.len());
            match self.below(6) {
                0 => bytes[at] = self.below(256) as u8,
                1 | 2 => {
                    let value = EXTREMES[self.below(EXTREMES.len())];
                    let width = [2, 4, 8][self.below(3)];
                    let mut raw = value.to_le_bytes()[..width].to_vec();
                    if self.below(2) == 0 {
                        raw.reverse();
                    }
                    for (old, new) in bytes[at..].iter_mut().zip(raw) {
                        *old = new;
                    }
                }
                3 => bytes.truncate(at),
                4 => {
                    let end = (at + 1 + self.below(64)).min(bytes.len());
                    let part = bytes[at..end].to_vec();
                    bytes.splice(at..at, part);
                }
                _ => {
                    let end = (at + 1 + self.below(64)).min(bytes.len());
                    bytes.drain(at..end);
                }
            }
        }
        bytes
    }
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    out.write_all(bytes).unwrap();
    out.finish().unwrap()
}

fn gunzip(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(bytes)
        .read_to_end(&mut out)
        .unwrap();
    out
}

/// A build with every kind of thing a file can hold.
fn build() -> UniversalSchematic {
    let mut build = UniversalSchematic::new("hostile".to_string());
    for (x, y, z) in [(0, 0, 0), (1, 0, 0), (3, 2, 1)] {
        build.set_block(x, y, z, &BlockState::new("minecraft:stone"));
    }
    for (at, block) in [
        (
            (0, 1, 0),
            "minecraft:chest[facing=north]{Items:[{Slot:0b,id:\"minecraft:dirt\",Count:3b}]}",
        ),
        ((1, 1, 0), "minecraft:oak_stairs[facing=east,half=top]"),
        (
            (2, 1, 0),
            "minecraft:oak_sign[rotation=4]{Text1:'{\"text\":\"@a=rc([0,0,0],[1,1,1])\"}'}",
        ),
    ] {
        build
            .set_block_from_string(at.0, at.1, at.2, block)
            .unwrap();
    }
    build
}

type Reader = fn(&[u8]) -> bool;

/// What `f` did wrong, if anything: it must return, and soon.
fn misbehaves(f: impl FnOnce() -> bool) -> Result<bool, String> {
    let started = Instant::now();
    let read = catch_unwind(AssertUnwindSafe(f)).map_err(|panic| {
        let text = panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()));
        format!("panicked: {}", text.unwrap_or_default())
    })?;
    if started.elapsed() > Duration::from_secs(10) {
        return Err(format!("took {:?}", started.elapsed()));
    }
    Ok(read)
}

/// Read `rounds` damaged versions of `sample`. Of many, some must still be readable, or the
/// damage never got past the header.
fn survey(name: &str, sample: &[u8], zipped: bool, rounds: usize, read: Reader) -> Vec<String> {
    let mut failures = Vec::new();
    let whole = if zipped {
        gunzip(sample)
    } else {
        sample.to_vec()
    };
    let pack = |bytes: Vec<u8>| if zipped { gzip(&bytes) } else { bytes };
    assert!(
        read(&pack(whole.clone())),
        "{name}: the undamaged sample must read"
    );
    let mut rng = Rng(0x9e37_79b9 ^ name.len() as u64);
    let mut readable = 0;
    for round in 0..rounds {
        let damaged = pack(rng.damage(&whole));
        match misbehaves(|| read(&damaged)) {
            Ok(read) => readable += usize::from(read),
            Err(why) => failures.push(format!("{name} round {round}: {why}")),
        }
    }
    assert!(
        readable > 0 || rounds < 100,
        "{name}: no damaged file was readable"
    );
    failures
}

fn report(failures: Vec<String>) {
    let mut kinds = std::collections::BTreeMap::new();
    for failure in &failures {
        let (at, why) = failure.split_once(": ").unwrap();
        kinds.entry(why).or_insert_with(Vec::new).push(at);
    }
    let shown: Vec<String> = kinds
        .iter()
        .map(|(why, at)| format!("{}x {why}\n    first: {}", at.len(), at[0]))
        .collect();
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        shown.join("\n")
    );
}

/// Read as a user's file is read, then use the result: a build that was accepted must
/// also survive being measured and written again.
fn read_and_use(bytes: &[u8]) -> bool {
    let manager = get_manager();
    let manager = manager.lock().unwrap_or_else(|e| e.into_inner());
    // The bounded reader refuses worlds and region files outright.
    let read = if anvil::is_mca(bytes) || bytes.starts_with(b"PK") {
        manager.read(bytes)
    } else {
        manager.read_bounded(bytes, &limits())
    };
    let Ok(build) = read else {
        return false;
    };
    let _ = (
        build.total_blocks(),
        build.get_dimensions(),
        build.get_bounding_box(),
    );
    let _ = nucleation::insign::compile_schematic_insign(&build);
    for format in [
        "litematic",
        "schematic",
        "mcstructure",
        "snapshot",
        "structure_nbt",
        "structure_snbt",
    ] {
        let _ = manager.write(format, &build, None);
    }
    true
}

/// The bytes of one named, uncompressed NBT tag.
fn tag(kind: u8, name: &str, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    out.extend((name.len() as u16).to_be_bytes());
    out.extend(name.as_bytes());
    out.extend(payload);
    out
}

fn compound(name: &str, tags: &[Vec<u8>]) -> Vec<u8> {
    let mut payload = tags.concat();
    payload.push(0);
    tag(10, name, &payload)
}

/// An MCEdit `.schematic`: 2x2x2 of stone and dirt, with one chest and one item.
fn classic() -> Vec<u8> {
    let array = |bytes: &[u8]| [&(bytes.len() as i32).to_be_bytes()[..], bytes].concat();
    let text = |s: &str| [&(s.len() as u16).to_be_bytes()[..], s.as_bytes()].concat();
    let list = |kind: u8, items: &[Vec<u8>]| {
        let mut out = vec![kind];
        out.extend((items.len() as i32).to_be_bytes());
        out.extend(items.concat());
        out
    };
    let int = |name: &str, value: i32| tag(3, name, &value.to_be_bytes());
    // Compounds in a list have no kind or name of their own.
    let chest = compound(
        "",
        &[
            tag(8, "id", &text("Chest")),
            int("x", 1),
            int("y", 0),
            int("z", 1),
        ],
    );
    let place = list(6, &[0.5f64, 1.0, 0.5].map(|v| v.to_be_bytes().to_vec()));
    let item = compound("", &[tag(8, "id", &text("Item")), tag(9, "Pos", &place)]);
    let short = |name: &str| tag(2, name, &2i16.to_be_bytes());
    gzip(&compound(
        "Schematic",
        &[
            short("Width"),
            short("Height"),
            short("Length"),
            tag(8, "Materials", &text("Alpha")),
            tag(7, "Blocks", &array(&[1, 3, 0, 54, 1, 1, 200, 3])),
            tag(7, "Data", &array(&[0, 1, 0, 2, 3, 4, 15, 0])),
            tag(7, "AddBlocks", &array(&[0, 0, 0, 1])),
            tag(9, "TileEntities", &list(10, &[chest[3..].to_vec()])),
            tag(9, "Entities", &list(10, &[item[3..].to_vec()])),
        ],
    ))
}

/// The NBT of the first chunk in a region file.
fn first_chunk(mca: &[u8]) -> Vec<u8> {
    let entry = (0..1024).map(|i| i * 4).find(|&i| mca[i + 3] > 0).unwrap();
    let at = u32::from_be_bytes([0, mca[entry], mca[entry + 1], mca[entry + 2]]) as usize * 4096;
    let len = u32::from_be_bytes(mca[at..at + 4].try_into().unwrap()) as usize;
    assert_eq!(mca[at + 4], 2, "zlib");
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(&mca[at + 5..at + 4 + len])
        .read_to_end(&mut out)
        .unwrap();
    out
}

/// A region file holding one chunk.
fn region_of(chunk: &[u8]) -> Vec<u8> {
    let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    zlib.write_all(chunk).unwrap();
    let data = zlib.finish().unwrap();
    let sectors = (data.len() + 5).div_ceil(4096);
    let mut out = vec![0; 8192];
    out[..4].copy_from_slice(&[0, 0, 2, sectors.min(255) as u8]);
    out.extend((data.len() as u32 + 1).to_be_bytes());
    out.push(2);
    out.extend(data);
    out.resize(8192 + sectors * 4096, 0);
    out
}

fn samples() -> Vec<(&'static str, Vec<u8>, bool)> {
    let build = build();
    let zip = world::to_world_zip(&build, None).unwrap();
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&zip)).unwrap();
    let mut mca = Vec::new();
    let region = archive
        .file_names()
        .find(|n| n.contains("region/r."))
        .unwrap()
        .to_string();
    archive
        .by_name(&region)
        .unwrap()
        .read_to_end(&mut mca)
        .unwrap();
    vec![
        ("litematic", litematic::to_litematic(&build).unwrap(), true),
        ("schem", schematic::to_schematic(&build).unwrap(), true),
        (
            "schem-v2",
            schematic::to_schematic_version(&build, schematic::SchematicVersion::V2).unwrap(),
            true,
        ),
        (
            "mcstructure",
            mcstructure::to_mcstructure(&build).unwrap(),
            false,
        ),
        ("snapshot", snapshot::to_snapshot(&build).unwrap(), false),
        (
            "structure_nbt",
            structure_nbt::to_structure_nbt(&build).unwrap(),
            true,
        ),
        (
            "structure_snbt",
            structure_snbt::to_structure_snbt(&build).unwrap(),
            false,
        ),
        ("classic", classic(), true),
        ("mca", mca, false),
        ("world.zip", zip, false),
    ]
}

#[test]
fn every_format_survives_damaged_files() {
    let mut failures = Vec::new();
    for (name, bytes, zipped) in samples() {
        failures.extend(survey(name, &bytes, zipped, 400, read_and_use));
    }
    report(failures);
}

#[test]
fn chunks_survive_damage() {
    let (_, mca, _) = samples()
        .into_iter()
        .find(|(name, ..)| *name == "mca")
        .unwrap();
    let chunk = first_chunk(&mca);
    let read = |chunk: &[u8]| {
        let mca = region_of(chunk);
        let _ = anvil::McaFile::from_bytes(&mca, 0, 0);
        let _ = anvil::parse_entity_mca(&mca, 0, 0);
        if let Ok(mut file) = anvil::RegionReader::new_auto(std::io::Cursor::new(&mca)) {
            for (x, z) in file.chunk_positions() {
                let _ = file.read_chunk(x, z);
            }
        }
        read_and_use(&mca)
    };
    report(survey("chunk", &chunk, false, 600, read));
}

/// Without limits, as the plain functions are called on trusted files. A size that a file
/// merely claims must still not be believed.
#[test]
fn the_plain_readers_survive_damaged_files() {
    let readers: &[(&str, Reader)] = &[
        ("litematic", |b| litematic::from_litematic(b).is_ok()),
        ("schem", |b| schematic::from_schematic(b).is_ok()),
        ("mcstructure", |b| mcstructure::from_mcstructure(b).is_ok()),
        ("snapshot", |b| snapshot::from_snapshot(b).is_ok()),
        ("structure_nbt", |b| {
            structure_nbt::from_structure_nbt(b).is_ok()
        }),
        ("structure_snbt", |b| {
            structure_snbt::from_structure_snbt(b).is_ok()
        }),
        ("classic", |b| {
            classic_schematic::from_classic_schematic(b).is_ok()
        }),
        ("mca", |b| world::from_mca(b).is_ok()),
        ("world.zip", |b| world::from_world_zip(b).is_ok()),
    ];
    let samples = samples();
    let mut failures = Vec::new();
    for (name, read) in readers {
        let (_, bytes, zipped) = samples.iter().find(|(n, ..)| n == name).unwrap();
        failures.extend(survey(name, bytes, *zipped, 200, *read));
    }
    report(failures);
}

/// The real files, as shipped: damaged once decompressed, and cut short as they are.
#[test]
fn the_sample_files_survive_damage() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/samples");
    let mut paths: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.metadata().unwrap().len() < 12_000)
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    let mut failures = Vec::new();
    for path in paths {
        let bytes = std::fs::read(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !read_and_use(&bytes) {
            continue;
        }
        let zipped = bytes.starts_with(&[0x1f, 0x8b]);
        failures.extend(survey(&name, &bytes, zipped, 40, read_and_use));
        for part in 1..8 {
            let cut = &bytes[..bytes.len() * part / 8];
            if let Err(why) = misbehaves(|| read_and_use(cut)) {
                failures.push(format!("{name} cut {part}: {why}"));
            }
        }
    }
    report(failures);
}

/// A list or compound this deep overflows the stack of a parser that calls itself.
const DEPTH: usize = 200_000;

fn nested_compounds() -> Vec<u8> {
    [&b"\x0a\0\0"[..], &b"\x0a\0\x01a".repeat(DEPTH)].concat()
}

fn nested_lists() -> Vec<u8> {
    [
        &b"\x0a\0\0\x09\0\x01a"[..],
        &b"\x09\0\0\0\x01".repeat(DEPTH),
    ]
    .concat()
}

#[test]
fn deep_nesting_is_refused() {
    let little = [&b"\x0a\0\0"[..], &b"\x0a\x01\0a".repeat(DEPTH)].concat();
    let (compounds, lists) = (nested_compounds(), nested_lists());
    for bytes in [gzip(&compounds), gzip(&lists), compounds, lists, little] {
        assert!(!read_and_use(&bytes));
        #[cfg(feature = "routing")]
        assert!(nucleation::design::Design::from_litematic_layered_bytes(&bytes).is_err());
    }
    for (open, close) in [("{a:", "}"), ("[", "]"), ("[{a:", "}]")] {
        let nested = format!("{}1{}", open.repeat(DEPTH), close.repeat(DEPTH));
        let file = format!(
            "{{DataVersion:4000,size:[1,1,1],palette:[],data:[],entities:[],extra:{nested}}}"
        );
        assert!(!read_and_use(file.as_bytes()));
        assert!(structure_snbt::from_structure_snbt(file.as_bytes()).is_err());

        let mut build = build();
        let block = format!("minecraft:chest{{a:{nested}}}");
        assert!(build.set_block_from_string(0, 0, 0, &block).is_err());
        assert!(build.try_set_block_str(0, 0, 0, &block).is_err());
        assert!(nucleation::nbt::parse_snbt(&format!("{{a:{nested}}}")).is_err());
    }
}

#[test]
fn deep_nesting_in_a_chunk_is_refused() {
    for chunk in [nested_compounds(), nested_lists()] {
        let mca = region_of(&chunk);
        assert!(!read_and_use(&mca));
        let _ = anvil::McaFile::from_bytes(&mca, 0, 0);
        let _ = anvil::parse_entity_mca(&mca, 0, 0);
    }
}

/// Arrays and lists whose length is negative, or far more than the file holds.
#[test]
fn impossible_lengths_are_refused() {
    let readers: &[(&str, Reader)] = &[
        ("any", read_and_use),
        ("litematic", |b| litematic::from_litematic(b).is_ok()),
        ("schem", |b| schematic::from_schematic(b).is_ok()),
        ("structure_nbt", |b| {
            structure_nbt::from_structure_nbt(b).is_ok()
        }),
        ("classic", |b| {
            classic_schematic::from_classic_schematic(b).is_ok()
        }),
        #[cfg(feature = "routing")]
        ("layered", |b| {
            nucleation::design::Design::from_litematic_layered_bytes(b).is_ok()
        }),
    ];
    let mut failures = Vec::new();
    for length in [-1, i32::MIN, i32::MAX] {
        let length = length.to_be_bytes();
        // Byte, int and long arrays, then lists of bytes, compounds and lists.
        let payloads = [7u8, 11, 12]
            .map(|kind| (kind, length.to_vec()))
            .into_iter()
            .chain([1u8, 10, 9].map(|of| (9, [&[of][..], &length].concat())));
        for (kind, payload) in payloads {
            let chunk = compound("", &[tag(kind, "Blocks", &payload)]);
            let file = gzip(&chunk);
            for (name, read) in readers {
                match misbehaves(|| read(&file)) {
                    Ok(read) => assert!(!read, "{name} read tag {kind} of {length:?}"),
                    Err(why) => failures.push(format!("{name} tag {kind} {length:?}: {why}")),
                }
            }
            if let Err(why) = misbehaves(|| read_and_use(&region_of(&chunk))) {
                failures.push(format!("mca tag {kind} {length:?}: {why}"));
            }
        }
    }
    report(failures);
}

/// A few KB of gzip that inflate past the limit are cut off, not buffered.
#[test]
fn a_decompression_bomb_is_refused() {
    // The array itself is allowed, so that only the byte limit can stop it.
    let limits = DecodeLimits {
        max_nbt_collection_items: usize::MAX,
        ..limits()
    };
    let size = limits.max_decompressed_bytes as i32 + 1;
    let zeros = [&size.to_be_bytes()[..], &vec![0; size as usize]].concat();
    let bomb = gzip(&compound("", &[tag(7, "Blocks", &zeros)]));
    assert!(bomb.len() < limits.max_input_bytes);
    let manager = get_manager();
    let manager = manager.lock().unwrap_or_else(|e| e.into_inner());
    assert!(manager.read_bounded(&bomb, &limits).is_err());
    for error in [
        litematic::from_litematic_bounded(&bomb, &limits).unwrap_err(),
        schematic::from_schematic_bounded(&bomb, &limits).unwrap_err(),
    ] {
        let error = error.to_string();
        assert!(error.contains("decompressed byte limit"), "{error}");
    }
}

/// A ZIP archive of `files`, each deflated.
fn zip_of(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let deflated = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in files {
        zip.start_file(name, deflated).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// Make every entry's central directory record claim to hold `size` bytes.
fn claim_size(zip: &mut [u8], size: u32) {
    let mut records = 0;
    for at in 0..zip.len() - 28 {
        if zip[at..].starts_with(b"PK\x01\x02") {
            zip[at + 24..at + 28].copy_from_slice(&size.to_le_bytes());
            records += 1;
        }
    }
    assert!(records > 0);
}

/// What the eager and the streaming reader say about a world ZIP: the first
/// error, or how many blocks or chunks there are.
fn read_world(zip: &[u8], limits: &DecodeLimits) -> [Result<usize, String>; 2] {
    let eager = world::from_world_zip_with_limits(zip, None, limits);
    let stream = WorldSource::from_zip_bytes_with_limits(zip.to_vec(), limits)
        .and_then(|source| source.chunks()?.map(|c| c.map(|_| 1)).sum::<Result<usize, _>>());
    [
        eager.map(|w| w.total_blocks() as usize).map_err(|e| e.to_string()),
        stream.map_err(|e| e.to_string()),
    ]
}

fn refused(result: Result<usize, String>, why: &str) {
    let error = result.expect_err(why);
    assert!(error.contains(why), "{error}");
}

fn ordinary_world() -> Vec<u8> {
    world::to_world_zip(&build(), None).unwrap()
}

#[test]
fn an_ordinary_world_zip_fits_the_limits() {
    for (read, name) in read_world(&ordinary_world(), &limits()).into_iter().zip(["eager", "stream"]) {
        assert!(read.unwrap() > 0, "{name}");
    }
}

/// A region of zeros deflates about a thousandfold. It must be cut off at the
/// limit, whether or not the archive admits its size.
#[test]
fn a_world_zip_bomb_is_refused() {
    let limits = limits();
    let zeros = vec![0; limits.max_decompressed_bytes + 1];
    let honest = zip_of(&[("world/region/r.0.0.mca".into(), zeros)]);
    assert!(honest.len() < 64 * 1024);
    let mut lying = honest.clone();
    claim_size(&mut lying, 8192);
    for bomb in [&honest, &lying] {
        for read in read_world(bomb, &limits) {
            refused(read, "decompressed byte limit");
        }
    }
}

/// Files that each fit still share one allowance.
#[test]
fn world_zip_files_share_the_decompression_limit() {
    let limits = limits();
    let third = vec![0; limits.max_decompressed_bytes / 3 + 1];
    let files: Vec<_> = (0..3)
        .map(|i| (format!("world/region/r.{i}.0.mca"), third.clone()))
        .collect();
    let zip = zip_of(&files);
    let eager = |bounds| {
        world::from_world_zip_with_limits(&zip, bounds, &limits)
            .map(|w| w.total_blocks() as usize)
            .map_err(|e| e.to_string())
    };
    refused(eager(None), "decompressed byte limit");
    // A crop only pays for the regions it touches.
    assert_eq!(eager(Some((0, 0, 0, 600, 1, 1))), Ok(0));

    // The stream holds one region at a time: its blocks and entities together.
    let half = vec![0; limits.max_decompressed_bytes / 2 + 1];
    let pair = zip_of(&[
        ("world/region/r.0.0.mca".into(), half.clone()),
        ("world/entities/r.0.0.mca".into(), half),
    ]);
    for read in read_world(&pair, &limits) {
        refused(read, "decompressed byte limit");
    }
}

#[test]
fn a_level_dat_bomb_is_refused() {
    let limits = limits();
    let zeros = vec![0; limits.max_decompressed_bytes + 1];
    // Once inflated by the archive, once by the gzip stream inside it.
    let nested = [&(zeros.len() as i32).to_be_bytes()[..], &zeros].concat();
    let nested = gzip(&compound("", &[tag(7, "Data", &nested)]));
    for level in [zeros, nested] {
        let zip = zip_of(&[("world/level.dat".into(), level)]);
        let limits = DecodeLimits {
            max_nbt_collection_items: usize::MAX,
            ..limits.clone()
        };
        let [eager, _] = read_world(&zip, &limits);
        refused(eager, "decompressed byte limit");
    }
}

#[test]
fn world_zips_with_too_many_files_are_refused() {
    let limits = DecodeLimits {
        max_regions: 4,
        ..limits()
    };
    let empty = |name: &str, n: usize| -> Vec<_> {
        (0..n).map(|i| (name.replace('#', &i.to_string()), Vec::new())).collect()
    };
    let players = empty("world/playerdata/#.dat", limits.max_archive_entries() + 1);
    for read in read_world(&zip_of(&players), &limits) {
        refused(read, "archive entry limit");
    }
    let regions = zip_of(&empty("world/region/r.#.0.mca", 5));
    let [eager, _] = read_world(&regions, &limits);
    refused(eager, "region limit");
}

/// The functions without limits use the defaults. The archive only claims to
/// be huge, so that the test need not write a gigabyte.
#[test]
fn the_plain_world_zip_readers_are_limited_too() {
    let mut zip = zip_of(&[("world/region/r.0.0.mca".into(), vec![0; 8192])]);
    assert!(world::from_world_zip(&zip).is_ok());
    claim_size(&mut zip, 3 << 30);
    let stream = WorldSource::from_zip_bytes(zip.clone()).unwrap();
    for error in [
        world::from_world_zip(&zip).unwrap_err(),
        world::from_world_zip_bounded(&zip, 0, 0, 0, 1, 1, 1).unwrap_err(),
        stream.chunks().unwrap().next().unwrap().err().unwrap(),
    ] {
        let error = error.to_string();
        assert!(error.contains("decompressed byte limit"), "{error}");
    }
}

/// An empty section is four bytes in the file and 8 KiB once read.
#[test]
fn a_chunk_with_impossibly_many_sections_is_refused() {
    let chunk = |sections: i32| {
        let mut list = vec![10];
        list.extend(sections.to_be_bytes());
        for i in 0..sections {
            list.extend(tag(1, "Y", &[i as u8]));
            list.push(0);
        }
        region_of(&compound("", &[tag(9, "sections", &list)]))
    };
    let read = |mca: Vec<u8>| {
        let mut region = anvil::RegionReader::new(std::io::Cursor::new(mca), 0, 0).unwrap();
        region.read_chunk(0, 0).map(|c| c.unwrap().sections.len())
    };
    assert_eq!(read(chunk(256)).unwrap(), 256);
    assert!(read(chunk(257)).unwrap_err().to_string().contains("sections"));
}

/// Damage to the archive itself: names, sizes, offsets and compressed data.
#[test]
fn zipped_worlds_survive_damage_to_the_archive() {
    let read = |b: &[u8]| read_world(b, &limits()).iter().any(|r| r.is_ok());
    report(survey("world.zip", &ordinary_world(), false, 200, read));
}

/// Exporting a layered design reads its own litematic back to add the manifest.
/// Block entity data nested too deep for any reader stops the export there.
#[cfg(feature = "routing")]
#[test]
fn a_layered_design_nobody_could_read_is_not_written() {
    use nucleation::design::Design;
    use nucleation::nbt::{NbtMap, NbtValue};
    let design = |depth: usize| {
        let mut value = NbtValue::Int(1);
        for _ in 0..depth {
            let mut map = NbtMap::new();
            map.insert("a".to_string(), value);
            value = NbtValue::Compound(map);
        }
        let mut chest = BlockEntity::new("minecraft:chest".to_string(), (0, 1, 0));
        std::sync::Arc::make_mut(&mut chest.nbt).insert("extra".to_string(), value);
        let mut build = build();
        build.default_region.add_block_entity(chest);
        Design::for_schematic("deep", build)
    };
    let shallow = design(8).to_litematic_layered_bytes().unwrap();
    assert!(Design::from_litematic_layered_bytes(&shallow).is_ok());
    let error = design(200).to_litematic_layered_bytes().unwrap_err();
    assert!(error.contains("depth"), "{error}");
}

#[test]
fn a_wrong_palette_max_is_refused() {
    for palette_max in [-2i32, 20_000_000] {
        let short = |name, value: i16| tag(2, name, &value.to_be_bytes());
        let int = |name, value: i32| tag(3, name, &value.to_be_bytes());
        let schem = compound(
            "Schematic",
            &[
                int("Version", 2),
                int("DataVersion", 3465),
                short("Width", 1),
                short("Height", 1),
                short("Length", 1),
                int("PaletteMax", palette_max),
                compound("Palette", &[int("minecraft:stone", 0)]),
                tag(7, "BlockData", &[0, 0, 0, 1, 0]),
            ],
        );
        assert!(!read_and_use(&gzip(&schem)), "{palette_max}");
    }
}

#[test]
fn a_far_away_block_entity_does_not_stretch_the_file() {
    let mut build = build();
    for y in [1 << 24, i32::MAX, i32::MIN] {
        let chest = BlockEntity::new("minecraft:chest".to_string(), (0, y, 0));
        build.default_region.add_block_entity(chest);
    }
    let size = build.default_region.to_compact().size;
    assert_eq!(size, (4, 3, 2));
    // Near ones still count.
    let sign = BlockEntity::new("minecraft:sign".to_string(), (9, 0, 0));
    build.default_region.add_block_entity(sign);
    assert_eq!(build.default_region.to_compact().size, (10, 3, 2));
    let started = Instant::now();
    assert!(read_and_use(&litematic::to_litematic(&build).unwrap()));
    assert!(started.elapsed() < Duration::from_secs(5));
}

const SIGNS: &[&str] = &[
    "@io.a=rc([0,0,0],[0,0,6])\n#type=\"input\"\n#data_type=\"unsigned\"\n#bus.width=4\n#bus.bit_order=\"lsb_first\"\n#bus.face=\"east\"",
    "@rc([0,64,0],[31,66,3])\n#route_zone=\"bus_north include\"\n// a comment",
    "@zones.n=ac([-5,0,-5],[7,0,7])\n#zones.n:route_zone.name=\"north\"\n#zones.n:route_zone.mode=\"exclude\"",
    "#$global:cell.name=\"full_adder\"\n#$global:cell.version=\"1.2.0\"",
    "@sum+=rc([0,0,0],[1,1,1])\n@all=sum+zones.n\n#all:doc={\"a\":[1,2.5,null,true,\"é\"],\"b\":{}}",
];

/// Both entry points for a set of signs.
fn compile_signs(signs: &[([i32; 3], String)]) -> bool {
    use nucleation::insign::{compile_insign, SignInput};
    let _ = nucleation::io_contract::insign_ext::contracts_json(signs);
    let signs = signs.iter().map(|(pos, text)| SignInput {
        pos: *pos,
        text: text.clone(),
    });
    compile_insign(signs.collect()).is_ok()
}

#[test]
fn insign_survives_broken_signs() {
    const PARTS: &[&str] = &[
        "@",
        "#",
        "=",
        "+",
        "+=",
        "-",
        "&",
        "(",
        ")",
        "[",
        "]",
        "{",
        "}",
        "\"",
        ",",
        ":",
        ".",
        "\\",
        "\n",
        " ",
        "rc(",
        "ac(",
        "$global",
        "2147483647",
        "-2147483648",
        "99999999999999999999",
        "1e999",
        "é",
        "\u{202e}",
        "😀",
        "\0",
        "//",
        "null",
        "@a=a",
        "@a=b\n@b=a",
        "bus.width",
    ];
    let positions = [
        [0, 0, 0],
        [i32::MAX; 3],
        [i32::MIN; 3],
        [30_000_000, -64, 5],
    ];
    let mut rng = Rng(7);
    let mut failures = Vec::new();
    let mut readable = 0;
    for round in 0..6000 {
        let mut signs: Vec<([i32; 3], String)> = Vec::new();
        for text in SIGNS {
            let mut chars: Vec<char> = text.chars().collect();
            for _ in 0..rng.below(4) {
                let at = rng.below(chars.len());
                match rng.below(3) {
                    0 => drop(chars.drain(at..(at + 1 + rng.below(6)).min(chars.len()))),
                    1 => drop(chars.splice(at..at, PARTS[rng.below(PARTS.len())].chars())),
                    _ => chars.truncate(at),
                }
            }
            let far = if rng.below(4) == 0 {
                rng.below(positions.len())
            } else {
                0
            };
            signs.push((positions[far], chars.into_iter().collect()));
        }
        match misbehaves(|| compile_signs(&signs)) {
            Ok(read) => readable += usize::from(read),
            Err(why) => failures.push(format!("round {round} {signs:?}: {why}")),
        }
    }
    assert!(readable > 0);
    report(failures);
}

fn compile_one(text: &str) -> Result<serde_json::Value, String> {
    use nucleation::insign::{compile_insign, SignInput};
    let signs = vec![SignInput {
        pos: [0, 0, 0],
        text: text.to_string(),
    }];
    compile_insign(signs).map_err(|e| e.to_string())
}

/// Each of these hung, ended the process or used all memory.
#[test]
fn insign_refuses_what_it_cannot_finish() {
    let base = "@r0=rc([0,0,0],[1,1,1])\n";
    let chain = |lines: usize, line: fn(usize) -> String| {
        base.to_string() + &(0..lines).map(line).collect::<String>()
    };
    for (text, why) in [
        ("#$global:a=[1,]".to_string(), "JSON"),
        ("#$global:a={\"b\":1".to_string(), "JSON"),
        (
            format!("#$global:a={}1{}", "[".repeat(200), "]".repeat(200)),
            "JSON",
        ),
        (
            format!("{base}@a={}r0{}", "(".repeat(DEPTH), ")".repeat(DEPTH)),
            "nested",
        ),
        (format!("{base}@a=r0{}", "+r0".repeat(DEPTH)), "256 regions"),
        (chain(40, |i| format!("@r{}=r{i}+r{i}\n", i + 1)), "boxes"),
        (chain(5000, |i| format!("@r{}=r{i}\n", i + 1)), "built on"),
        ("@é=rc([0,0,0],[1,1,1])".to_string(), "ASCII"),
        // Found by the insign_text fuzz target.
        ("#c\u{74}\u{754}:x1\t".to_string(), "ASCII"),
        (
            "+#]:x=[]:x=[\"x=[\" \u{b}  \"x=[\" \u{b}   @".to_string(),
            "matching",
        ),
    ] {
        let error = compile_one(&text).unwrap_err();
        assert!(error.contains(why), "{error}");
        assert!(error.len() < 300, "{error}");
    }
}

#[test]
fn insign_still_takes_ordinary_signs() {
    let signs = "@a=rc([0,0,0],[1,1,1])\n#a:label=\"é\" // shown in the editor\n#a:list=[1,{\"x\":\"]\"}] // ok\n\
        ; a comment\n@b=ac([5,5,5],[6,6,6])#b:n=2\n@c=(a + b)\n#$global:v=-1.5e3";
    let map = compile_one(signs).unwrap();
    assert_eq!(map["a"]["metadata"]["label"], "é");
    assert_eq!(map["a"]["metadata"]["list"][1]["x"], "]");
    assert_eq!(map["b"]["metadata"]["n"], 2);
    assert_eq!(map["c"]["bounding_boxes"].as_array().unwrap().len(), 2);
    assert_eq!(map["$global"]["metadata"]["v"], -1500.0);
    assert!(compile_one("@a=b\n@b=a").unwrap_err().contains("ycle"));
}

#[cfg(feature = "routing")]
#[test]
fn design_documents_survive_damage() {
    use nucleation::design::Design;
    let design = Design::for_schematic("hostile", build());
    let read: Reader = |bytes| match Design::from_nucm_bytes(bytes) {
        Ok(design) => {
            let _ = (design.flatten(), design.to_litematic_layered_bytes());
            true
        }
        Err(_) => false,
    };
    let mut failures = survey("nucm", &design.to_nucm_bytes().unwrap(), false, 600, read);
    let layered = design.to_litematic_layered_bytes().unwrap();
    let read: Reader = |bytes| Design::from_litematic_layered_bytes(bytes).is_ok();
    failures.extend(survey("layered", &layered, true, 400, read));
    report(failures);
}
