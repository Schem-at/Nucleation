//! Flying machine parts that are known to work.
//!
//! Every module is built on one eight-block engine, one block thick:
//!
//! ```text
//! slime/1 front @0,0,0 4x2x1
//! z=0
//! <O >S S  S
//! S  S  <S >O
//! ```
//!
//! The left four blocks are the rear half and the right four the front half.
//! The rear observer fires the piston that pushes the front half ahead; the
//! front observer then fires the piston that reaches back and pulls the rear
//! half after it. One block every ten game ticks, two blocks a second.
//!
//! Each observer feeds its piston directly. That is what makes the engine work
//! in both materials and at every angle: the smaller six-block engine sends the
//! signal through its slime, which honey does not conduct, and it cannot climb
//! because quasi-connectivity fires both of its pistons at once.
//!
//! The tests below fly every module along all six directions in both materials.

use mc_tick::{Dir, ALL_DIRS};
use serde::{Deserialize, Serialize};

use super::blocks::{BlockMap, Cell, Frame};
use super::ir::{SlimeIr, View};
use super::kinematics::{analyze, FlightConfig, FlightReport, Kick};
use super::push_preview::preview_push;
use super::SlimestoneError;

/// The sticky block a module is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Material {
    /// Slime blocks.
    #[default]
    Slime,
    /// Honey blocks.
    Honey,
}

impl Material {
    /// Both materials.
    pub const ALL: [Material; 2] = [Material::Slime, Material::Honey];

    /// The block it names.
    pub fn block(self) -> &'static str {
        match self {
            Material::Slime => "minecraft:slime_block",
            Material::Honey => "minecraft:honey_block",
        }
    }

    /// The one it does not stick to.
    pub fn other(self) -> Self {
        match self {
            Material::Slime => Material::Honey,
            Material::Honey => Material::Slime,
        }
    }
}

/// The modules in the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleKind {
    /// Flies one way only. Nothing can send it back.
    OneWayEngine,
    /// Flies along its direction, or back, depending on which end is touched.
    TwoWayEngine,
    /// Two one-way engines side by side, one slime and one honey, touching along
    /// their whole length without sticking.
    DualLaneEngine,
    /// A two-way engine with a deck to stand on.
    Elevator,
    /// A two-way engine between two obsidian docks.
    DockingStation,
    /// A one-way engine set off by an observer that stays behind.
    ObserverStarter,
    /// A one-way engine carrying cargo.
    PayloadExtension,
}

impl ModuleKind {
    /// Every module.
    pub const ALL: [ModuleKind; 7] = [
        ModuleKind::OneWayEngine,
        ModuleKind::TwoWayEngine,
        ModuleKind::DualLaneEngine,
        ModuleKind::Elevator,
        ModuleKind::DockingStation,
        ModuleKind::ObserverStarter,
        ModuleKind::PayloadExtension,
    ];

    /// Build it to travel along `direction`, with default docks and cargo.
    pub fn build(self, direction: Dir, material: Material) -> Result<Module, SlimestoneError> {
        match self {
            ModuleKind::OneWayEngine => Ok(one_way_engine(direction, material)),
            ModuleKind::TwoWayEngine => Ok(two_way_engine(direction, material)),
            ModuleKind::DualLaneEngine => Ok(dual_lane_engine(direction, material)),
            ModuleKind::Elevator => Ok(elevator(direction, material)),
            ModuleKind::DockingStation => docking_station(direction, material, 8),
            ModuleKind::ObserverStarter => Ok(observer_starter(direction, material)),
            ModuleKind::PayloadExtension => {
                payload_extension(direction, material, 4, "minecraft:cobblestone")
            }
        }
    }
}

/// A built module and how to set it off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Module {
    /// Which module it is.
    pub kind: ModuleKind,
    /// The way it travels when `kicks` are applied.
    #[serde(serialize_with = "dir_name")]
    pub direction: Dir,
    /// What it is made of.
    pub material: Material,
    /// The blocks, near the origin.
    pub blocks: BlockMap,
    /// Send it off along `direction`.
    pub kicks: Vec<Kick>,
    /// Send it back. Empty when it cannot come back.
    ///
    /// For a docking station these are where the machine is once it has reached
    /// the far dock; for the others, where it was built.
    pub return_kicks: Vec<Kick>,
}

fn dir_name<S: serde::Serializer>(dir: &Dir, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(dir.name())
}

impl Module {
    /// Fly it for `ticks` with its own kicks.
    pub fn fly(&self, ticks: u64) -> Result<FlightReport, SlimestoneError> {
        analyze(&self.blocks, &FlightConfig { ticks, ..FlightConfig::kicked(self.kicks.clone()) })
    }

    /// Fly it back for `ticks` with its return kicks.
    pub fn fly_back(&self, ticks: u64) -> Result<FlightReport, SlimestoneError> {
        let kicks = self.return_kicks.clone();
        analyze(&self.blocks, &FlightConfig { ticks, ..FlightConfig::kicked(kicks) })
    }

    /// Its compact form, cut so that the engine lies in the page.
    pub fn ir(&self) -> SlimeIr {
        let view = match self.direction {
            Dir::North | Dir::South => View::Side,
            _ => View::Front,
        };
        SlimeIr::from_blocks_in(&self.blocks, view)
    }
}

/// The tick modules are set off on.
const START: u64 = 1;

// Positions in the canonical frame: travel along +x, up +y.
const PUSHER: Cell = [1, 1, 0];
/// What the rear observer watches.
const GO: Cell = [-1, 1, 0];
/// What the front observer watches.
const BACK: Cell = [4, 0, 0];
/// The free faces of the front half's sticky blocks.
const CARGO: [Cell; 7] =
    [[2, 2, 0], [3, 2, 0], [2, 1, 1], [3, 1, 1], [2, 1, -1], [3, 1, -1], [4, 1, 0]];

/// Obsidian, because anything movable would stick to the machine if the two met.
fn touch(at: Cell) -> Kick {
    Kick { block: "minecraft:obsidian".to_string(), ..Kick::touch(at, START) }
}

/// One engine in the plane `z = lane`. A plain pusher makes it one-way: it can
/// push the front half ahead but not pull it back.
fn engine(material: Material, reversible: bool, lane: i32) -> BlockMap {
    let pusher = if reversible { "sticky_piston[facing=east]" } else { "piston[facing=east]" };
    let sticky = material.block();
    [
        ([0, 1, lane], "observer[facing=west]"),
        ([1, 1, lane], pusher),
        ([0, 0, lane], sticky),
        ([1, 0, lane], sticky),
        ([2, 1, lane], sticky),
        ([3, 1, lane], sticky),
        ([2, 0, lane], "sticky_piston[facing=west]"),
        ([3, 0, lane], "observer[facing=east]"),
    ]
    .into_iter()
    .collect()
}

/// A module in the canonical frame, before it is turned.
struct Plan {
    kind: ModuleKind,
    material: Material,
    blocks: BlockMap,
    kicks: Vec<Kick>,
    return_kicks: Vec<Kick>,
}

impl Plan {
    fn turned(self, direction: Dir) -> Module {
        let frame = Frame::travelling(direction);
        let turn = |kicks: Vec<Kick>| {
            kicks.into_iter().map(|k| Kick { pos: frame.cell(k.pos), ..k }).collect()
        };
        Module {
            kind: self.kind,
            direction,
            material: self.material,
            blocks: self.blocks.oriented(frame),
            kicks: turn(self.kicks),
            return_kicks: turn(self.return_kicks),
        }
    }
}

/// An engine that flies one way. Eight blocks.
pub fn one_way_engine(direction: Dir, material: Material) -> Module {
    Plan {
        kind: ModuleKind::OneWayEngine,
        material,
        blocks: engine(material, false, 0),
        kicks: vec![touch(GO)],
        return_kicks: Vec::new(),
    }
    .turned(direction)
}

/// An engine that flies either way. Eight blocks.
pub fn two_way_engine(direction: Dir, material: Material) -> Module {
    Plan {
        kind: ModuleKind::TwoWayEngine,
        material,
        blocks: engine(material, true, 0),
        kicks: vec![touch(GO)],
        return_kicks: vec![touch(BACK)],
    }
    .turned(direction)
}

/// Two one-way lanes, the first in `material` and the second in the other.
///
/// Each block of one lane touches its twin in the other, so slime only ever
/// meets honey and a piston only ever meets a piston.
pub fn dual_lane_engine(direction: Dir, material: Material) -> Module {
    let mut blocks = engine(material, false, 0);
    blocks.merge(&engine(material.other(), false, 1));
    Plan {
        kind: ModuleKind::DualLaneEngine,
        material,
        blocks,
        kicks: vec![touch(GO), touch([GO[0], GO[1], 1])],
        return_kicks: Vec::new(),
    }
    .turned(direction)
}

/// A two-way engine with a cobblestone deck.
///
/// Going up or down, the deck rings the top sticky block, level with it, with
/// clear air above; the machine is the same either way up and only the kick
/// differs. In a level direction it is a ferry, with the deck on top.
pub fn elevator(direction: Dir, material: Material) -> Module {
    let vertical = direction.axis() == Dir::Up.axis();
    let deck: &[Cell] = if vertical {
        &[[3, 2, 0], [3, 1, 1], [3, 1, -1]]
    } else {
        &[[2, 2, 0], [3, 2, 0]]
    };
    let mut blocks = engine(material, true, 0);
    for at in deck {
        blocks.set(*at, "minecraft:cobblestone");
    }
    let plan = Plan {
        kind: ModuleKind::Elevator,
        material,
        blocks,
        kicks: vec![touch(GO)],
        return_kicks: vec![touch(BACK)],
    };
    if direction != Dir::Down {
        return plan.turned(direction);
    }
    let up = plan.turned(Dir::Up);
    Module { direction, kicks: up.return_kicks, return_kicks: up.kicks, ..up }
}

/// The furthest apart [`docking_station`] will put its docks.
pub const MAX_DOCK_DISTANCE: u32 = 256;

/// A two-way engine at an obsidian dock, with another `distance` blocks ahead.
///
/// Sent off, it flies until the far dock stops it and comes to rest whole. Sent
/// back from there, it returns to where it started.
pub fn docking_station(
    direction: Dir,
    material: Material,
    distance: u32,
) -> Result<Module, SlimestoneError> {
    if !(1..=MAX_DOCK_DISTANCE).contains(&distance) {
        return Err(SlimestoneError::InvalidModule(format!(
            "docks must be 1 to {MAX_DOCK_DISTANCE} blocks apart, not {distance}"
        )));
    }
    let far = distance as i32;
    let mut blocks = engine(material, true, 0);
    // Beside each observer's line of sight, not in it: that cell is the call point.
    blocks.set([-1, 0, 0], "minecraft:obsidian");
    blocks.set([4 + far, 1, 0], "minecraft:obsidian");
    let plan = Plan {
        kind: ModuleKind::DockingStation,
        material,
        blocks,
        kicks: vec![touch(GO)],
        return_kicks: vec![touch([BACK[0] + far, BACK[1], BACK[2]])],
    };
    Ok(plan.turned(direction))
}

/// A one-way engine beside a fixed observer that sets it off.
///
/// The observer feeds the pusher from the side and touches nothing sticky, so
/// the machine leaves it behind. Change the block it watches, with a note block,
/// a door, or anything else, and the engine starts.
pub fn observer_starter(direction: Dir, material: Material) -> Module {
    let mut blocks = engine(material, false, 0);
    let above = |by: i32| [PUSHER[0], PUSHER[1] + by, PUSHER[2]];
    blocks.set(above(1), "observer[facing=up]");
    Plan {
        kind: ModuleKind::ObserverStarter,
        material,
        blocks,
        kicks: vec![touch(above(2))],
        return_kicks: Vec::new(),
    }
    .turned(direction)
}

/// Most cargo [`payload_extension`] can hold.
///
/// Set by the faces there are to stick to. The heaviest stroke is then eleven
/// blocks, one under the limit.
pub const MAX_CARGO: usize = CARGO.len();

/// A one-way engine with `count` blocks of `cargo` stuck to its front half.
///
/// Fails for more than [`MAX_CARGO`], and for cargo the engine cannot hold:
/// obsidian will not move, torches break, glazed terracotta does not stick.
pub fn payload_extension(
    direction: Dir,
    material: Material,
    count: usize,
    cargo: &str,
) -> Result<Module, SlimestoneError> {
    let invalid = |why: String| Err(SlimestoneError::InvalidModule(why));
    if count > MAX_CARGO {
        return invalid(format!("the engine holds {MAX_CARGO} blocks, not {count}"));
    }
    let mut blocks = engine(material, false, 0);
    for at in &CARGO[..count] {
        blocks.set(*at, cargo);
    }
    let push = preview_push(&blocks, PUSHER)?;
    if CARGO[..count].iter().any(|at| !push.pushed.contains(at)) {
        return invalid(format!("`{cargo}` does not move with the engine"));
    }
    let plan = Plan {
        kind: ModuleKind::PayloadExtension,
        material,
        blocks,
        kicks: vec![touch(GO)],
        return_kicks: Vec::new(),
    };
    Ok(plan.turned(direction))
}

/// Every module along every direction in both materials.
pub fn all_modules() -> impl Iterator<Item = Module> {
    ModuleKind::ALL.into_iter().flat_map(|kind| {
        ALL_DIRS.into_iter().flat_map(move |dir| {
            Material::ALL
                .into_iter()
                .map(move |material| kind.build(dir, material).expect("the defaults are valid"))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::super::blocks::{prop, step};
    use super::super::kinematics::Verdict;
    use super::super::push_preview::{PushFailure, Stroke};
    use super::*;

    const TICKS: u64 = 125;

    fn along(dir: Dir, blocks: i32) -> Cell {
        let (x, y, z) = dir.delta();
        [x * blocks, y * blocks, z * blocks]
    }

    fn label(m: &Module) -> String {
        format!("{:?} {} {:?}\n{}", m.kind, m.direction.name(), m.material, m.ir().to_text())
    }

    /// Whole, unjammed, at two blocks a second along `dir`, every piston working.
    fn assert_flies(m: &Module, report: &FlightReport, dir: Dir) {
        let what = label(m);
        assert!(report.is_clean_flight(), "{what}{report:#?}");
        assert_eq!(report.per_cycle, along(dir, 1), "{what}");
        assert_eq!((report.period, report.velocity), (Some(10), 2.0), "{what}");
        assert_eq!(report.displacement, along(dir, 12), "{what}");
        for piston in &report.pistons {
            assert!(piston.extends >= 11 && piston.retracts >= 11, "{what}{piston:?}");
        }
    }

    fn assert_kind_flies(kind: ModuleKind) {
        for dir in ALL_DIRS {
            for material in Material::ALL {
                let m = kind.build(dir, material).unwrap();
                assert_flies(&m, &m.fly(TICKS).unwrap(), dir);
            }
        }
    }

    #[test]
    fn one_way_engine_flies_and_cannot_be_sent_back() {
        assert_kind_flies(ModuleKind::OneWayEngine);
        for dir in ALL_DIRS {
            let back = two_way_engine(dir, Material::Slime).return_kicks;
            let m = Module { return_kicks: back, ..one_way_engine(dir, Material::Slime) };
            let report = m.fly_back(TICKS).unwrap();
            assert_ne!(report.verdict, Verdict::Flying, "{}", label(&m));
        }
    }

    #[test]
    fn two_way_engine_flies_out_and_back() {
        assert_kind_flies(ModuleKind::TwoWayEngine);
        for dir in ALL_DIRS {
            for material in Material::ALL {
                let m = two_way_engine(dir, material);
                assert_flies(&m, &m.fly_back(TICKS).unwrap(), dir.opposite());
            }
        }
    }

    #[test]
    fn dual_lane_engine_flies_with_both_lanes_working() {
        assert_kind_flies(ModuleKind::DualLaneEngine);
        // Each piston moves its own lane's four blocks, never the neighbour's.
        for dir in ALL_DIRS {
            let report = dual_lane_engine(dir, Material::Honey).fly(TICKS).unwrap();
            assert_eq!(report.pistons.len(), 4);
            assert!(report.pistons.iter().all(|p| p.max_push + p.max_pull == 4), "{report:#?}");
        }
    }

    #[test]
    fn elevator_flies_both_ways_with_a_deck_that_faces_up() {
        assert_kind_flies(ModuleKind::Elevator);
        for dir in ALL_DIRS {
            for material in Material::ALL {
                let m = elevator(dir, material);
                assert_flies(&m, &m.fly_back(TICKS).unwrap(), dir.opposite());
                let deck: Vec<Cell> = m
                    .blocks
                    .iter()
                    .filter(|(_, d)| *d == "minecraft:cobblestone")
                    .map(|(at, _)| at)
                    .collect();
                assert!(deck.len() >= 2);
                for at in deck {
                    let head = step(step(at, Dir::Up), Dir::Up);
                    assert!(m.blocks.get(step(at, Dir::Up)).is_none(), "{}", label(&m));
                    assert!(m.blocks.get(head).is_none(), "{}", label(&m));
                }
            }
        }
    }

    #[test]
    fn docking_station_parks_whole_and_comes_home() {
        for dir in ALL_DIRS {
            for material in Material::ALL {
                for distance in [1, 2, 5, 8] {
                    let m = docking_station(dir, material, distance).unwrap();
                    let what = label(&m);
                    let out = m.fly(200).unwrap();
                    assert_eq!(out.verdict, Verdict::Stalled, "{what}{out:#?}");
                    assert!(out.settled && out.left_behind.is_empty(), "{what}{out:#?}");
                    assert_eq!(out.displacement, along(dir, distance as i32), "{what}");
                    assert!(
                        out.jams.iter().all(|j| j.reason == PushFailure::ImmovableBlock
                            && j.blocker == "minecraft:obsidian"),
                        "only the dock may stop it: {what}{out:#?}"
                    );

                    let mut kicks = m.kicks.clone();
                    kicks.extend(m.return_kicks.iter().map(|k| Kick { on: 130, ..k.clone() }));
                    let trip = FlightConfig { ticks: 400, ..FlightConfig::kicked(kicks) };
                    let home = analyze(&m.blocks, &trip).unwrap();
                    assert_eq!(home.verdict, Verdict::Returning, "{what}{home:#?}");
                    assert!(home.settled && home.left_behind.is_empty(), "{what}{home:#?}");
                    let far = home.trajectory.iter().map(|p| {
                        (0..3).map(|i| (p.min[i] - home.trajectory[0].min[i]).abs()).max()
                    });
                    assert!(far.max().flatten() >= Some(distance as i32), "{what}{home:#?}");
                }
            }
        }
    }

    #[test]
    fn docks_must_leave_room_to_fly() {
        for distance in [0, MAX_DOCK_DISTANCE + 1] {
            let built = docking_station(Dir::East, Material::Slime, distance);
            assert!(matches!(built, Err(SlimestoneError::InvalidModule(_))));
        }
    }

    #[test]
    fn observer_starter_launches_the_engine_and_stays_put() {
        assert_kind_flies(ModuleKind::ObserverStarter);
        // It starts from the starter alone: nothing else was touched.
        for dir in ALL_DIRS {
            let m = observer_starter(dir, Material::Slime);
            let watched = m.kicks[0].pos;
            let starter = m.blocks.iter().find(|(at, d)| {
                prop(d, "facing")
                    .and_then(super::super::blocks::parse_dir)
                    .is_some_and(|f| d.contains("observer") && step(*at, f) == watched)
            });
            let (starter, _) = starter.expect("an observer watches the kick");
            let report = m.fly(TICKS).unwrap();
            let blocks = report.trajectory[0];
            let inside = (0..3).all(|i| (blocks.min[i]..=blocks.max[i]).contains(&starter[i]));
            assert!(!inside, "the starter is not part of the machine");
        }
    }

    #[test]
    fn payload_extension_flies_with_every_load_it_accepts() {
        for dir in ALL_DIRS {
            for count in 0..=MAX_CARGO {
                // Alternate, so both materials see every direction and load.
                let material = Material::ALL[(count + dir as usize) % 2];
                let m = payload_extension(dir, material, count, "cobblestone").unwrap();
                let report = m.fly(TICKS).unwrap();
                assert_flies(&m, &report, dir);
                let heaviest = report.pistons.iter().map(|p| p.max_push).max();
                assert_eq!(heaviest, Some(4 + count), "{}", label(&m));
            }
        }
        assert_kind_flies(ModuleKind::PayloadExtension);
    }

    #[test]
    fn payload_beyond_the_limit_is_refused_or_reported() {
        let build = |n, cargo| payload_extension(Dir::East, Material::Slime, n, cargo);
        for (count, cargo) in [
            (MAX_CARGO + 1, "cobblestone"),
            (1, "obsidian"),
            (1, "torch"),
            (1, "lime_glazed_terracotta"),
        ] {
            assert!(matches!(build(count, cargo), Err(SlimestoneError::InvalidModule(_))));
        }

        // A full load and a row of two in front: thirteen.
        let mut m = build(MAX_CARGO, "cobblestone").unwrap();
        m.blocks.set([5, 1, 0], "cobblestone");
        assert_eq!(m.fly(TICKS).unwrap().verdict, Verdict::Flying);
        m.blocks.set([6, 1, 0], "cobblestone");
        let report = m.fly(TICKS).unwrap();
        assert_eq!((report.verdict, report.displacement), (Verdict::Stalled, [0; 3]));
        let jam = &report.jams[0];
        assert_eq!((jam.piston, jam.stroke, jam.load), (PUSHER, Stroke::Push, 13));
        assert_eq!(jam.reason, PushFailure::PushLimitExceeded);
    }

    /// The drawing in the module docs is the engine.
    #[test]
    fn the_documented_layout_is_what_is_built() {
        let drawn = "slime/1 front @0,0,0 4x2x1\nz=0\n<O >S S  S\nS  S  <S >O\n";
        assert_eq!(two_way_engine(Dir::East, Material::Slime).ir().to_text(), drawn);
        let docs = include_str!("modules.rs").lines().take_while(|l| l.starts_with("//!"));
        let docs: Vec<&str> = docs.map(|l| l.trim_start_matches("//!").trim()).collect();
        assert!(docs.join("\n").contains(drawn.trim()));
    }

    #[test]
    fn every_module_reads_back_from_its_text() {
        assert_eq!(all_modules().count(), 84);
        for m in all_modules() {
            let text = m.ir().to_text();
            assert_eq!(SlimeIr::parse(&text).unwrap().to_blocks().unwrap(), m.blocks, "{text}");
        }
    }
}
