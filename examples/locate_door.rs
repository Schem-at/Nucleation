//! Locate an open flat piston door in a sparse Java world ZIP (possibly
//! wrapped in one ZIP) without making a world-sized schematic.
//!
//!     cargo run --release --example locate_door -- <world.zip> <area> <opening-side>
//!
//! Area is width × height of the build, excluding its protruding control.
//! Outputs world-space JSON, including inclusive arguments for
//! Schematic.from_world_zip_bounded(world_bytes, *min, *max). Use the inner
//! ZIP's bytes. For TickSimulation pass the schematic bounding-box minimum
//! as hash origin and subtract it from the input and aperture coordinates.
//!
//! Assumes isolated builds surrounded by air. It reports all geometric
//! matches, and does not determine whether the circuit functions.

use nucleation::formats::{world::from_world_zip_bounded, world_stream::WorldSource};
use std::collections::HashSet;
use std::io::{Cursor, Read};
use std::path::Path;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Pos = [i32; 3];

fn world_zip(path: &Path) -> Result<Vec<u8>> {
    let bytes = std::fs::read(path)?;
    let mut zip = zip::ZipArchive::new(Cursor::new(&bytes))?;
    if zip.file_names().any(|n| n.ends_with(".mca")) {
        return Ok(bytes);
    }
    let mut nested = zip.file_names().filter(|n| n.ends_with(".zip"));
    let name = nested.next().ok_or("no world in archive")?.to_owned();
    if nested.next().is_some() {
        return Err("multiple inner ZIPs, select the world ZIP".into());
    }
    drop(nested);
    let mut world = Vec::new();
    zip.by_name(&name)?.read_to_end(&mut world)?;
    Ok(world)
}

/// Count touching edges and corners so diagonal wire steps and controls
/// stay in the build. The actual import uses every block in the box,
/// including disconnected blocks inside the component's extents.
fn component(blocks: &mut HashSet<Pos>, seed: Pos) -> (Pos, Pos, Vec<Pos>) {
    let (mut lo, mut hi) = (seed, seed);
    let mut points = vec![seed];
    let mut i = 0;
    while i < points.len() {
        let p = points[i];
        i += 1;
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
        for x in p[0] - 1..=p[0] + 1 {
            for y in p[1] - 1..=p[1] + 1 {
                for z in p[2] - 1..=p[2] + 1 {
                    if blocks.remove(&[x, y, z]) {
                        points.push([x, y, z]);
                    }
                }
            }
        }
    }
    (lo, hi, points)
}

#[derive(Debug, serde::Serialize)]
struct Door {
    min: Pos,
    max: Pos,
    input: Pos,
    aperture: [Pos; 2],
}

fn locate(bytes: &[u8], area: i64, side: i32) -> Result<Vec<Door>> {
    if area <= 0 || side <= 0 {
        return Err("area and side must be positive".into());
    }
    let source = WorldSource::from_zip_bytes(bytes.to_owned())?;
    let mut occupied = HashSet::new();
    let mut controls = Vec::new();
    for chunk in source.chunks()? {
        for (x, y, z, state) in chunk?.blocks() {
            let p = [x, y, z];
            occupied.insert(p);
            if state.name == "minecraft:lever"
                || nucleation::blockpedia::get_block(&state.name)
                    .is_some_and(|f| f.has_tag("buttons"))
            {
                controls.push(p);
            }
        }
    }

    let mut unseen = occupied.clone();
    let mut doors = vec![];
    for &seed in &controls {
        if !unseen.remove(&seed) {
            continue;
        }
        let (min, max, points) = component(&mut unseen, seed);
        // Width runs along X or Z. Distinguish equal-area builds by
        // checking all four frame edges and the empty square between them.
        let axis = if max[0] - min[0] > max[2] - min[2] {
            0
        } else {
            2
        };
        let width = max[axis] - min[axis] + 1;
        let height = max[1] - min[1] + 1;
        if i64::from(width) * i64::from(height) != area || side > width.min(height) - 2 {
            continue;
        }
        for &base in &points {
            let at = |dx, dy| {
                let mut p = base;
                p[axis] += dx;
                p[1] += dy + 1;
                p
            };
            let filled = |dx, dy| occupied.contains(&at(dx, dy));
            if (0..side).all(|i| {
                filled(i, -1)
                    && filled(i, side)
                    && filled(-1, i)
                    && filled(side, i)
                    && (0..side).all(|j| !filled(i, j))
            }) {
                for &input in &controls {
                    if points.contains(&input) {
                        doors.push(Door {
                            min,
                            max,
                            input,
                            aperture: [at(0, 0), at(side - 1, side - 1)],
                        });
                    }
                }
            }
        }
    }
    Ok(doors)
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 4 {
        return Err("usage: locate_door <world.zip> <area> <opening-side>".into());
    }
    let bytes = world_zip(Path::new(&args[1]))?;
    let doors = locate(&bytes, args[2].parse()?, args[3].parse()?)?;
    if doors.is_empty() {
        return Err("no matching open door".into());
    }
    for door in doors {
        let [x, y, z] = door.min;
        let [u, v, w] = door.max;
        let crop = from_world_zip_bounded(&bytes, x, y, z, u, v, w)?;
        println!(
            "{}",
            serde_json::json!({
                "door": door, "data_version": crop.metadata.source_data_version,
                "features": crop.metadata.source_enabled_features,
                "top_level_entities": crop.default_region.entities.len(),
            })
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_equal_area_builds_and_ignores_other_dimensions() -> Result<()> {
        use nucleation::formats::world::{to_world, zip_world_files};
        let mut schematic = nucleation::UniversalSchematic::new("frames".into());
        for z in [-4, 3] {
            for x in 0..4 {
                for y in 0..4 {
                    if x == 0 || x == 3 || y == 0 || y == 3 || z == 3 {
                        schematic.set_block_str(x, y, z, "minecraft:stone");
                    }
                }
            }
            schematic.set_block_str(1, 3, z - 1, "minecraft:lever");
        }
        let mut files = to_world(&schematic, None)?;
        // A similarly named region outside the overworld must be ignored.
        files.insert("DIM-1/region/r.0.-1.mca".into(), vec![0u8]);
        let world = zip_world_files(&files)?;
        let doors = locate(&world, 16, 2)?;
        assert_eq!(doors.len(), 1);
        assert_eq!(doors[0].input, [1, 3, -5]);
        assert_eq!(doors[0].aperture, [[1, 1, -4], [2, 2, -4]]);
        assert!(locate(&world, 15, 2)?.is_empty());
        Ok(())
    }

    #[test]
    fn large_world_crops_when_corpus_is_present() -> Result<()> {
        let root = std::env::var_os("DOOR_CORPUS")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "../door-corpus".into())
            .join("Regular");
        for (file, area, side, input, version, roots) in [
            ("360 7x7 [1.21.5+]", 360, 7, [122, 26, -78], 4310, 89),
            ("608 10x10 v2 [1.21+]", 608, 10, [-230, 129, -98], 3953, 50),
        ] {
            let path = root.join(file);
            if !path.is_file() {
                continue;
            }
            let bytes = world_zip(&path)?;
            let doors = locate(&bytes, area, side)?;
            assert_eq!(doors.len(), 1, "{file}");
            let door = &doors[0];
            assert_eq!(door.input, input);
            let [x, y, z] = door.min;
            let [u, v, w] = door.max;
            let crop = from_world_zip_bounded(&bytes, x, y, z, u, v, w)?;
            assert_eq!(crop.get_bounding_box().min, (x, y, z));
            assert_eq!(crop.get_bounding_box().max, (u, v, w));
            assert_eq!(crop.metadata.source_data_version, Some(version));
            assert_eq!(crop.default_region.entities.len(), roots);
        }
        Ok(())
    }
}
