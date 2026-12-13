//! The same offline compiler serves the independent workspace crates and
//! the standalone distribution. No game or network access during a build.
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::Path;

fn snapshot(dir: &Path, name: &str) -> BTreeMap<String, Value> {
    let path = dir.join(name);
    println!("cargo:rerun-if-changed={}", path.display());
    let file = std::fs::File::open(path).expect("open Blockpedia snapshot");
    serde_json::from_reader(flate2::read::GzDecoder::new(file)).expect("parse Blockpedia snapshot")
}

// Intern identical states across materials and property combinations.
fn state_id(table: &mut BTreeMap<String, u16>, state: &Value) -> u16 {
    let flags = [
        "conductor",
        "collisionFullCube",
        "canOcclude",
        "air",
        "signalSource",
        "wireSupport",
        "trapdoor",
        "requiresSupport",
        "gravity",
        "operatorOnly",
        "dynamic",
        "fullCube",
    ]
    .iter()
    .enumerate()
    .fold(0u16, |flags, (bit, name)| {
        flags | ((state[name].as_bool().expect(name) as u16) << bit)
    });
    let row = format!("State {{ flags: {flags}, sturdy: {}, connects: {}, push: {:?}, instrument: {:?}, blast: {:?} }}",
        state["sturdy"].as_u64().unwrap(), state["connects"].as_u64().unwrap(),
        state["push"].as_str().unwrap(), state["instrument"].as_str().unwrap(),
        state["blastResistance"].as_f64().unwrap() as f32);
    let next = table
        .len()
        .try_into()
        .expect("too many distinct Blockpedia states");
    *table.entry(row).or_insert(next)
}

pub fn generate(dir: &Path) {
    let semantics = snapshot(dir, "block_semantics.json.gz");
    let profiles = snapshot(dir, "block_physics.json.gz");
    assert!(
        profiles.keys().eq(semantics.keys()),
        "refresh both Blockpedia tables together"
    );
    let tags: Vec<_> = semantics
        .values()
        .flat_map(|s| s["tags"].as_array().unwrap())
        .map(|t| t.as_str().unwrap())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let air: Vec<_> = profiles
        .iter()
        .filter(|(_, p)| p["base"]["air"] == true)
        .map(|(id, _)| id.as_str())
        .collect();
    let mut code = format!("static AIR: &[&str] = &{air:?};\nstatic TAGS: &[&str] = &{tags:?};\nstatic BLOCKS: &[Block] = &[\n");
    let mut table = BTreeMap::new();
    for (name, p) in &profiles {
        let id = name.strip_prefix("minecraft:").expect("vanilla block");
        let meta = &semantics[name];
        let kind = meta["kind"].as_str().unwrap();
        let block_tags: Vec<_> = meta["tags"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| u16::try_from(tags.binary_search(&s.as_str().unwrap()).unwrap()).unwrap())
            .collect();
        let base = state_id(&mut table, &p["base"]);
        let variants = p["variants"].as_array().unwrap();
        // Use the default value at index zero on each axis. Only properties
        // that can change a result occur here, e.g. type, not waterlogged, for slabs.
        let mut axes = BTreeMap::new();
        let mut count = 1;
        for (prop, value) in p["defaults"].as_object().unwrap() {
            let mut vals = vec![value.as_str().unwrap()];
            for variant in variants {
                let v = variant["when"][prop].as_str().unwrap();
                if !vals.contains(&v) {
                    vals.push(v);
                }
            }
            count *= vals.len();
            axes.insert(prop, vals);
        }
        assert!(count <= p["states"].as_u64().unwrap() as usize);
        let mut states = vec![base; count];
        for variant in variants {
            let idx = axes.iter().fold(0, |idx, (prop, vals)| {
                idx * vals.len()
                    + vals
                        .iter()
                        .position(|v| *v == variant["when"][*prop])
                        .unwrap()
            });
            assert_eq!(states[idx], base, "duplicate state override for {name}");
            states[idx] = state_id(&mut table, &variant["facts"]);
        }
        let axes = axes
            .iter()
            .map(|(k, vs)| format!("({k:?}, &{vs:?})"))
            .collect::<Vec<_>>()
            .join(",");
        let entity = p["blockEntity"].as_bool().unwrap();
        let strength = p["strength"].as_f64().unwrap() as f32;
        writeln!(code, "Block {{ id:{id:?}, kind:{kind:?}, tags:&{block_tags:?}, axes:&[{axes}], states:&{states:?}, entity:{entity}, strength:{strength:?} }},").unwrap();
    }
    let mut states = vec![""; table.len()];
    for (row, index) in &table {
        states[*index as usize] = row;
    }
    writeln!(
        code,
        "];\nstatic STATES: &[State] = &[{}];",
        states.join(",\n")
    )
    .unwrap();
    std::fs::write(
        Path::new(&std::env::var_os("OUT_DIR").unwrap()).join("physics.rs"),
        code,
    )
    .unwrap();
}

#[allow(dead_code)]
fn main() {
    generate(Path::new("../../data/blockpedia"));
}
