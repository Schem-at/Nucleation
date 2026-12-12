//! Stream the Rust side of the external, seeded door comparison.
//! See tools/gametest/verify_egg_doors.py for input checks and the Java comparison.

#[cfg(not(feature = "mc-tick"))]
fn main() {
    eprintln!("door_trace requires --features mc-tick");
    std::process::exit(1);
}

#[cfg(feature = "mc-tick")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use nucleation::{
        formats::world::from_world_zip_bounded,
        tick::{from_schematic, Bounds, Pos, TickSettleMode},
    };
    use serde_json::json;
    use std::io::{self, Read, Write};

    #[derive(serde::Deserialize)]
    struct Run {
        area: [i32; 6],
        input: [i32; 3],
        aperture: [i32; 6],
        actions: Vec<u64>,
        ticks: u64,
        seed: i64,
    }

    // A single JSON argument contains the measurement parameters. The
    // checksum-verified save arrives on stdin and is never extracted to disk.
    let run: Run = serde_json::from_str(&std::env::args().nth(1).ok_or("missing run parameters")?)?;
    let [x, y, z, u, v, w] = run.area;
    let mut raw = Vec::new();
    io::stdin().read_to_end(&mut raw)?;
    let schematic = from_world_zip_bounded(&raw, x, y, z, u, v, w)?;
    let (ox, oy, oz) = schematic.get_bounding_box().min;
    let mut sim = from_schematic(
        &schematic,
        TickSettleMode::InWorld,
        Pos::new(ox, oy, oz),
        &[],
    )?;
    sim.discard_recording();
    sim.set_rng_seed(run.seed);
    let local = |x, y, z| Pos::new(x - ox, y - oy, z - oz);
    let absolute = |[x, y, z]: [f64; 3]| [x + f64::from(ox), y + f64::from(oy), z + f64::from(oz)];
    let [x, y, z] = run.input;
    let control = local(x, y, z);
    let [x, y, z, u, v, w] = run.aperture;
    let aperture = Bounds::new(local(x, y, z), local(u, v, w));
    let slots = |i: &mc_tick::Inventory| {
        json!(i
            .stacks
            .iter()
            .map(|s| (s.slot, &s.id, s.count))
            .collect::<Vec<_>>())
    };
    let mut out = io::BufWriter::new(io::stdout().lock());
    let status = sim.run(40);
    if status != mc_tick::StopReason::Completed {
        return Err(format!("warmup stopped ({status:?}) {:?}", sim.refusal()).into());
    }
    for t in 0..=run.ticks {
        if run.actions.contains(&t) {
            sim.use_block(control);
        }
        if t > 0 {
            let status = sim.step();
            if status != mc_tick::StopReason::Completed {
                return Err(format!("tick {t} stopped ({status:?}) {:?}", sim.refusal()).into());
            }
        }
        let mut inventories = serde_json::Map::new();
        let mut blocks = Vec::new();
        for (p, id) in sim.world().iter_non_air() {
            let (x, y, z) = (p.x + ox, p.y + oy, p.z + oz);
            let state = sim.registry().descriptor(id).ok_or("unregistered block")?;
            blocks.push((x, y, z, state));
            if let Some(inv) = sim.inventory(p) {
                inventories.insert(format!("{x},{y},{z}"), slots(inv));
            }
            // DoorCapture logs ComparatorBlockEntity output, not the
            // comparator-readable value of every container.
            if state.starts_with("minecraft:comparator[") {
                let signal = sim.comparator_outputs().get(&p).copied().unwrap_or(0);
                inventories.insert(format!("{x},{y},{z}:output"), json!(signal));
            }
        }
        let mut entities = Vec::new();
        // Keep nonfinite components explicit. JSON null would conflate
        // a NaN cart with an infinite velocity.
        let velocity = |v: [f64; 3]| {
            v.map(|f| {
                if f.is_finite() {
                    json!(f)
                } else {
                    json!(f.to_string())
                }
            })
        };
        for cart in sim.minecarts().iter().filter(|c| !c.removed) {
            entities.push(json!([
                cart.id,
                cart.kind,
                absolute(cart.pos),
                velocity(cart.vel)
            ]));
            if let Some(inv) = &cart.inventory {
                inventories.insert(cart.id.to_string(), slots(inv));
            }
        }
        for body in sim.entity_bodies().iter().filter(|b| !b.is_minecart) {
            let pos = [
                (body.min[0] + body.max[0]) * 0.5,
                body.min[1],
                (body.min[2] + body.max[2]) * 0.5,
            ];
            entities.push(json!([body.id, body.kind, absolute(pos), null]));
        }
        for item in sim.item_entities().iter().filter(|e| !e.removed) {
            entities.push(json!([
                item.id,
                "minecraft:item",
                absolute(item.pos),
                velocity(item.vel)
            ]));
        }
        serde_json::to_writer(
            &mut out,
            &(
                t,
                !sim.has_block_collision(aperture),
                blocks,
                entities,
                inventories,
            ),
        )?;
        writeln!(&mut out)?;
    }
    Ok(out.flush()?)
}
