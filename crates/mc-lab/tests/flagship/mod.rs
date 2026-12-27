//! What the flagship builds share: a build drawn block by block goes into
//! `mc-tick`, comes to rest there, and comes out as files.

use std::collections::BTreeSet;
use std::path::PathBuf;

use mc_lab::slimestone::{BlockMap, Cell};
use mc_tick::{Pos, Simulation, Structure};

/// The game version the files are saved for. Without one, `mc-tick` has no
/// collision shapes for blocks that are not full cubes, and honey is one.
const DATA_VERSION: i32 = 4903;

/// A build standing in a fresh world, just as it was drawn.
pub struct Site {
    /// The world it stands in.
    pub sim: Simulation,
    offset: Cell,
}

impl Site {
    /// Place `map` without block updates.
    pub fn new(map: &BlockMap) -> Self {
        let (snbt, offset) = map.to_snbt();
        let structure = Structure::parse(&snbt).unwrap();
        let mut sim = Simulation::new(structure.bounds(4));
        sim.set_data_version(DATA_VERSION);
        let (registry, world) = sim.registry_and_world_mut();
        structure.place(world, registry, Pos::new(0, 0, 0));
        mc_tick::intern_companions(sim.registry_mut());
        let mut table = std::mem::take(sim.behaviours_mut());
        mc_tick::register_all_at(sim.registry_mut(), &mut table, Pos::new(0, 0, 0));
        *sim.behaviours_mut() = table;
        assert_eq!(sim.unknown_report(), None);
        let ((solid, frictions, heights, webs), _, _, _) =
            mc_tick::vanilla::environment_tables(sim.registry());
        sim.set_physics_tables(solid, frictions, heights, webs);
        let order = structure.placement_order(
            mc_tick::vanilla::is_collision_full_cube,
            mc_tick::vanilla::has_dynamic_shape,
        );
        sim.place_on_place(&order);
        Self { sim, offset }
    }

    /// Right-click a block of the build.
    pub fn click(&mut self, at: Cell) {
        let [x, y, z] = std::array::from_fn(|i| at[i] - self.offset[i]);
        self.sim.use_block(Pos::new(x, y, z));
    }

    /// Stand a minecart in the build.
    #[allow(dead_code)] // The cruiser's cart is flown by its schematic's own test.
    pub fn park(&mut self, cart: [f64; 3]) {
        let pos = std::array::from_fn(|i| cart[i] - f64::from(self.offset[i]));
        self.sim.spawn_minecart("minecraft:minecart".into(), pos, [0.0; 3]);
    }

    /// Every block there is now, in the coordinates of the drawing.
    pub fn blocks(&self) -> BlockMap {
        let block = |(at, state): (Pos, _)| {
            ([at.x, at.y, at.z], self.sim.registry().descriptor(state).unwrap().to_string())
        };
        let now: BlockMap = self.sim.world().iter_non_air().map(block).collect();
        now.translated(self.offset)
    }
}

/// `drawn` after its own first run, with every block back where it was.
///
/// Dust is drawn as dots and takes its shape from its neighbours once a signal
/// has been through it. That is the only difference allowed.
pub fn at_rest(drawn: &BlockMap, site: &Site) -> BlockMap {
    assert!(site.sim.is_quiescent());
    let rest = site.blocks();
    assert_eq!(rest.len(), drawn.len());
    for ((at, was), (now_at, now)) in drawn.iter().zip(rest.iter()) {
        let dust = was.contains("redstone_wire") && now.contains("redstone_wire");
        assert!(at == now_at && (dust || was == now), "{at:?}: {was} became {now}");
    }
    rest
}

/// Where the finished files live.
pub fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../research/slimestone-cruiser")
}

/// Structure SNBT in the gametest spelling, which is what `nucleation port`
/// reads, with a minecart standing at `cart`.
pub fn structure_text(build: &BlockMap, cart: [f64; 3]) -> String {
    let (lo, hi) = build.bounds().unwrap();
    let spelled = |d: &str| d.replace('[', "{").replace(']', "}").replace('=', ":");
    let palette: BTreeSet<String> = build.iter().map(|(_, d)| spelled(d)).collect();
    let quoted: Vec<String> = palette.iter().map(|d| format!("\"{d}\"")).collect();
    let data: Vec<String> = build
        .iter()
        .map(|(at, d)| {
            let [x, y, z]: Cell = std::array::from_fn(|i| at[i] - lo[i]);
            format!("{{pos: [{x}, {y}, {z}], state: \"{}\"}}", spelled(d))
        })
        .collect();
    let [x, y, z]: Cell = std::array::from_fn(|i| hi[i] - lo[i] + 1);
    let pos: [f64; 3] = std::array::from_fn(|i| cart[i] - f64::from(lo[i]));
    let in_block = pos.map(|p| p.floor() as i32);
    let pos = format!("[{}d, {}d, {}d]", pos[0], pos[1], pos[2]);
    let cart = format!(
        "{{blockPos: {in_block:?}, pos: {pos}, nbt: {{id: \"minecraft:minecart\", OnGround: 1b, \
         Motion: [0.0d, 0.0d, 0.0d], Pos: {pos}}}}}"
    );
    format!(
        "{{DataVersion: {DATA_VERSION}, size: [{x}, {y}, {z}], data: [{}], entities: [{cart}], palette: [{}]}}",
        data.join(", "),
        quoted.join(", ")
    )
}
