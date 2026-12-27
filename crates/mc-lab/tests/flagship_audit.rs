//! The auditor against the published schematics, read back from the files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use mc_lab::slimestone::{
    analyze_schematic, BlockMap, Cell, FindingKind, IslandKind, PistonState, SlimeIr,
    SlimestoneAudit,
};

fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../research/slimestone-cruiser")
}

/// As much of NBT as a Sponge schematic needs.
enum Tag {
    Int(i32),
    Bytes(Vec<u8>),
    Compound(BTreeMap<String, Tag>),
    Other,
}

struct Nbt<'a>(&'a [u8]);

impl Nbt<'_> {
    fn take<const N: usize>(&mut self) -> [u8; N] {
        let (head, rest) = self.0.split_first_chunk().expect("the file ends early");
        self.0 = rest;
        *head
    }

    fn count(&mut self) -> usize {
        i32::from_be_bytes(self.take()) as usize
    }

    fn skip(&mut self, bytes: usize) -> Vec<u8> {
        let (head, rest) = self.0.split_at(bytes);
        self.0 = rest;
        head.to_vec()
    }

    fn text(&mut self) -> String {
        let bytes = u16::from_be_bytes(self.take());
        String::from_utf8(self.skip(bytes.into())).unwrap()
    }

    fn tag(&mut self, kind: u8) -> Tag {
        match kind {
            1 => drop(self.skip(1)),
            2 => return Tag::Int(i16::from_be_bytes(self.take()).into()),
            3 => return Tag::Int(i32::from_be_bytes(self.take())),
            4 | 6 => drop(self.skip(8)),
            5 => drop(self.skip(4)),
            7 => {
                let bytes = self.count();
                return Tag::Bytes(self.skip(bytes));
            }
            8 => drop(self.text()),
            9 => {
                let [of] = self.take();
                (0..self.count()).for_each(|_| drop(self.tag(of)));
            }
            10 => {
                let mut fields = BTreeMap::new();
                loop {
                    let [kind] = self.take();
                    if kind == 0 {
                        return Tag::Compound(fields);
                    }
                    let name = self.text();
                    fields.insert(name, self.tag(kind));
                }
            }
            11 | 12 => {
                let bytes = self.count() * if kind == 11 { 4 } else { 8 };
                self.skip(bytes);
            }
            _ => panic!("NBT tag {kind}"),
        }
        Tag::Other
    }
}

fn field<'a>(tag: &'a Tag, name: &str) -> &'a Tag {
    let Tag::Compound(fields) = tag else { panic!("{name}: not in a compound") };
    fields.get(name).unwrap_or_else(|| panic!("no {name}"))
}

fn int(tag: &Tag) -> i32 {
    let Tag::Int(n) = tag else { panic!("not a number") };
    *n
}

/// Every cell of a Sponge v3 schematic, air included, as any reader of schematics
/// would hand them over.
fn read_schem(path: &Path) -> Vec<(Cell, String)> {
    let gzip = Command::new("gzip").arg("-dc").arg(path).output().expect("gzip is installed");
    assert!(gzip.status.success(), "{}", String::from_utf8_lossy(&gzip.stderr));
    let mut nbt = Nbt(&gzip.stdout);
    let [kind] = nbt.take();
    nbt.text();
    let root = nbt.tag(kind);
    let schematic = field(&root, "Schematic");
    let [width, length] = ["Width", "Length"].map(|side| int(field(schematic, side)));
    let blocks = field(schematic, "Blocks");
    let Tag::Compound(palette) = field(blocks, "Palette") else { panic!("palette") };
    let names: BTreeMap<i32, &String> = palette.iter().map(|(d, id)| (int(id), d)).collect();
    let Tag::Bytes(data) = field(blocks, "Data") else { panic!("data") };
    // Varints, seven bits a byte, along x, then z, then y.
    let mut ids = Vec::new();
    let mut open = false;
    for byte in data {
        if !open {
            ids.push((0i32, 0));
        }
        let (id, shift) = ids.last_mut().unwrap();
        *id |= i32::from(byte & 0x7f) << *shift;
        *shift += 7;
        open = byte & 0x80 != 0;
    }
    ids.iter()
        .enumerate()
        .map(|(i, (id, _))| {
            let i = i as i32;
            ([i % width, i / (width * length), i / width % length], names[id].clone())
        })
        .collect()
}

fn audit(name: &str) -> SlimestoneAudit {
    analyze_schematic(read_schem(&folder().join(name))).unwrap()
}

#[test]
fn the_reader_reads_the_published_blocks() {
    for name in ["flagship_cruiser", "flagship_elevator"] {
        let blocks: BlockMap =
            read_schem(&folder().join(format!("{name}.schem"))).into_iter().collect();
        let text = std::fs::read_to_string(folder().join(format!("{name}.slime"))).unwrap();
        let layout = SlimeIr::parse(&text).unwrap().to_blocks().unwrap();
        let (lo, _) = layout.bounds().unwrap();
        assert!(blocks == layout.translated(lo.map(|n| -n)), "{name}");
    }
}

/// All it is given is the file. It finds the 72 blocks of the ship among the docks,
/// and every stroke at exactly twelve, as flown.
#[test]
fn the_cruiser_is_one_ship_of_72_at_the_limit() {
    let a = audit("flagship_cruiser.schem");
    assert!(a.findings.is_empty(), "{:#?}", a.findings);
    assert!(a.unknown.is_empty(), "{:?}", a.unknown);
    assert_eq!((a.blocks, a.size), (1130, [70, 12, 16]));

    assert_eq!(a.machines.len(), 1);
    let ship = &a.machines[0];
    assert_eq!(ship.blocks.len(), 72);
    assert_eq!((ship.peak_load, ship.spare, ship.utilization), (12, 0, 1.0));
    assert!(ship.separators > 0);
    let kinds = |kind| a.islands.iter().filter(|i| i.kind == kind).count();
    assert_eq!((kinds(IslandKind::Slime), kinds(IslandKind::Honey)), (3, 3));

    assert_eq!(a.pistons.len(), 6);
    for p in &a.pistons {
        assert_eq!((p.push, p.pull, p.ratio()), (12, 12, "12/12".into()), "{p:?}");
    }
    // At home the four that push west are held by the obsidian there.
    let held = a.pistons.iter().filter(|p| p.state == PistonState::Held);
    let mut held: Vec<Cell> = held.map(|p| p.pos).collect();
    held.sort();
    assert_eq!(held.len(), 4);
    let mut by_docks: Vec<Cell> = a.docks.iter().flat_map(|d| d.holds.clone()).collect();
    by_docks.sort();
    assert_eq!(by_docks, held);
    assert!(a.docks.iter().all(|d| d.block == "minecraft:obsidian"));
}

/// Fifteen blocks of car in a building of sixteen hundred.
#[test]
fn the_elevator_is_a_car_of_15() {
    let a = audit("flagship_elevator.schem");
    assert!(a.findings.is_empty(), "{:#?}", a.findings);
    assert!(a.unknown.is_empty(), "{:?}", a.unknown);
    assert_eq!((a.blocks, a.size), (1667, [17, 27, 24]));

    assert_eq!(a.machines.len(), 1);
    let car = &a.machines[0];
    assert_eq!((car.blocks.len(), car.peak_load, car.spare), (15, 8, 4));
    assert_eq!(car.utilization, 0.625);

    let (own, stops): (Vec<_>, Vec<_>) = a.pistons.iter().partition(|p| p.machine.is_some());
    let mut loads: Vec<_> = own.iter().map(|p| (p.push, p.pull, p.state)).collect();
    loads.sort_by_key(|l| l.0);
    assert_eq!(loads, [(7, 7, PistonState::Ready), (8, 8, PistonState::Ready)]);
    // Two stops at each floor, with nothing to push.
    assert_eq!(stops.len(), 6);
    assert!(stops.iter().all(|p| p.state == PistonState::Idle && !p.sticky));
}

/// The published ship with its honey turned to slime: found, blamed, and mended.
#[test]
fn a_cruiser_without_honey_is_overloaded_and_gets_its_separators_back() {
    let slime = |d: String| d.replace("honey_block", "slime_block");
    let mut build: BlockMap = read_schem(&folder().join("flagship_cruiser.schem"))
        .into_iter()
        .map(|(at, d)| (at, slime(d)))
        .collect();
    let a = analyze_schematic(&build).unwrap();
    assert!(!a.is_sound());
    assert!(a.pistons.iter().any(|p| p.is_stuck() && p.load > 12), "{:#?}", a.pistons);
    let fix = a.findings.iter().find(|f| f.kind == FindingKind::MissingSeparator).unwrap();
    for swap in &fix.recolor {
        assert_eq!(swap.to, IslandKind::Honey);
        build.set(swap.pos, "honey_block");
    }
    let mended = analyze_schematic(&build).unwrap();
    assert!(mended.findings.is_empty(), "{:#?}", mended.findings);
    assert_eq!((mended.machines[0].blocks.len(), mended.machines[0].peak_load), (72, 12));
}

/// Doors, computers and cart tracks: whatever is in the file, there is an answer.
#[test]
fn every_schematic_in_the_corpus_can_be_audited() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../mc-tick/tests/corpus/structures");
    let mut pistons = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "snbt") {
            continue;
        }
        let blocks = BlockMap::from_snbt(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let started = std::time::Instant::now();
        let a = analyze_schematic(&blocks).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        assert_eq!((a.blocks, a.pistons.len()), (blocks.len(), blocks.pistons().count()));
        pistons += a.pistons.len();
        if !a.pistons.is_empty() {
            println!(
                "{}: {} blocks, {} pistons, {} machines, {:?}, {:?}",
                path.file_stem().unwrap().to_string_lossy(),
                a.blocks,
                a.pistons.len(),
                a.machines.len(),
                a.findings.iter().map(|f| f.kind).collect::<Vec<_>>(),
                started.elapsed()
            );
        }
    }
    assert!(pistons > 100, "only {pistons} pistons were audited");
}
