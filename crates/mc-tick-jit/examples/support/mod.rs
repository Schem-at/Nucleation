use mc_tick::{embed::SimulationBuilder, Bounds, Descriptor, Pos, Simulation};
use quartz_nbt::{
    io::{read_nbt, Flavor},
    NbtCompound, NbtTag,
};
use std::{fs::File, io::BufReader, path::Path};
pub type Error = Box<dyn std::error::Error>;
pub fn board(path: &Path) -> Result<Simulation, Error> {
    load(path, &[])
}
pub fn load(path: &Path, harness: &[(Pos, &str)]) -> Result<Simulation, Error> {
    let (root, _) = read_nbt(&mut BufReader::new(File::open(path)?), Flavor::GzCompressed)?;
    let s: &NbtCompound = root.get("Schematic")?;
    let b: &NbtCompound = s.get("Blocks")?;
    let palette: &NbtCompound = b.get("Palette")?;
    let mut states = vec![""; palette.inner().len()];
    for (name, tag) in palette.inner() {
        let NbtTag::Int(n) = tag else {
            return Err("bad palette".into());
        };
        *states.get_mut(*n as usize).ok_or("index out of range")? = name;
    }
    let Some(NbtTag::ByteArray(bytes)) = b.inner().get("Data") else {
        return Err("no Sponge data".into());
    };
    let size = |k: &str| s.get::<_, i16>(k).map(i32::from);
    let (x, y, z) = (size("Width")?, size("Height")?, size("Length")?);
    if x <= 0
        || y <= 0
        || z <= 0
        || i64::from(x + 8) * i64::from(y + 8) * i64::from(z + 8) > 16_000_000
    {
        return Err("invalid fixture dimensions".into());
    }
    let mut builder = SimulationBuilder::new(Bounds::new(
        Pos::new(-4, -4, -4),
        Pos::new(x + 3, y + 3, z + 3),
    ));
    let mut it = bytes.iter().copied().map(|n| n as u8);
    for j in 0..y {
        for k in 0..z {
            for i in 0..x {
                let mut n = 0usize;
                for shift in [0, 7, 14, 21, 28] {
                    let v = it.next().ok_or("short block data")?;
                    n |= ((v & 127) as usize) << shift;
                    if v < 128 {
                        break;
                    }
                    if shift == 28 {
                        return Err("overlong varint".into());
                    }
                }
                let name = *states.get(n).ok_or("unknown palette id")?;
                if name != "minecraft:air" {
                    builder.set_block(Pos::new(i, j, k), name)
                }
            }
        }
    }
    if it.next().is_some() {
        return Err("trailing data".into());
    }
    for &(p, name) in harness {
        builder.set_block(p, name)
    }
    let mut sim = builder.build()?;
    sim.discard_recording();
    sim.settle();
    sim.run_until_quiescent(2000);
    if !sim.is_quiescent() {
        return Err("board did not settle".into());
    }
    Ok(sim)
}

pub fn read(sim: &Simulation, p: Pos) -> u8 {
    let desc = Descriptor::parse(sim.registry().descriptor(sim.world().get(p)).unwrap());
    if desc.name == "minecraft:comparator" {
        return sim.comparator_outputs().get(&p).copied().unwrap_or(0);
    }
    desc.get("power")
        .map(|s| s.parse().unwrap())
        .unwrap_or_else(|| 15 * u8::from(desc.flag("powered") || desc.flag("lit")))
}
