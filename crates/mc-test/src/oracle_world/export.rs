//! Hand the plots to real Minecraft, straight from the books.
//!
//! Two forms of the same thing: `plan.json`, which
//! `tools/oracle-world/java/VanillaOracle.java` drives with real clicks and
//! records tick by tick; and a datapack, with which any vanilla server or
//! single-player world can run the suite and mark each plot green or red.

use std::fmt::Write as _;
use std::path::Path;

use serde_json::json;

use super::anvil::{gzip_nbt, write_file};
use super::scan::{Plot, Scan};
use super::spec::add;
use super::state::{render_state, split_state};
use crate::spec::{Action, Expect, SettleMode};

/// Write `plan.json` at `path`.
pub fn write_plan(scan: &Scan, path: &Path) -> Result<(), String> {
    let plots: Vec<serde_json::Value> = scan
        .plots
        .iter()
        .map(|plot| {
            let spec = &plot.spec;
            json!({
                "id": spec.id,
                "origin": spec.origin(),
                "size": spec.size(),
                "watch": spec.watch,
                "fields": spec.fields.names(),
                "settle": spec.case.settle,
                "setup": spec.case.setup,
                "seed": spec.case.seed,
                "horizon": spec.horizon,
                "actions": spec.case.actions,
            })
        })
        .collect();
    let plan = json!({ "format": 1, "plots": plots });
    let text = serde_json::to_string_pretty(&plan).expect("a plan serialises");
    write_file(path, (text + "\n").as_bytes())
}

/// Write the datapack into `<world>/datapacks/oracle`.
pub fn write_datapack(scan: &Scan, world: &Path) -> Result<(), String> {
    let pack = world.join("datapacks/oracle");
    if pack.exists() {
        std::fs::remove_dir_all(&pack).map_err(|e| format!("{}: {e}", pack.display()))?;
    }
    let data = pack.join("data/oracle");
    let function = |name: &str, body: &str| {
        write_file(
            &data.join(format!("function/{name}.mcfunction")),
            body.as_bytes(),
        )
    };

    // 94 is 1.21.11's data format, the oldest version the save opens in.
    let meta = json!({"pack": {
        "description": "mc-tick oracle suite, generated from the books in the plot chests",
        "min_format": 94, "max_format": 9999,
    }});
    write_file(&pack.join("pack.mcmeta"), meta.to_string().as_bytes())?;
    for tag in ["load", "tick"] {
        let body = json!({ "values": [format!("oracle:{tag}")] }).to_string();
        let path = pack.join(format!("data/minecraft/tags/function/{tag}.json"));
        write_file(&path, body.as_bytes())?;
    }

    let mut load = String::from(
        "scoreboard objectives add oracle.t dummy\n\
         scoreboard objectives add oracle.fail dummy\n",
    );
    for rule in [
        "random_tick_speed 0",
        "spawn_mobs false",
        "advance_weather false",
    ] {
        writeln!(load, "gamerule {rule}").expect("writing to a string");
    }
    load += "tellraw @a \"mc-tick oracle: /function oracle:all runs every plot, \
             /function oracle:<id>/start one, /function oracle:<id>/reset rebuilds it\"\n";
    function("load", &load)?;

    let mut tick = String::new();
    let mut all = String::new();
    for plot in &scan.plots {
        let id = &plot.spec.id;
        writeln!(
            tick,
            "execute if score {id} oracle.t matches 0.. run function oracle:{id}/tick"
        )
        .expect("writing to a string");
        writeln!(all, "function oracle:{id}/start").expect("writing to a string");
        let mut nbt = plot.template.clone();
        nbt.insert("author", "mc-tick oracle");
        write_file(&data.join(format!("structure/{id}.nbt")), &gzip_nbt(&nbt)?)?;
        for (name, body) in plot_functions(plot) {
            function(&format!("{id}/{name}"), &body)?;
        }
    }
    function("tick", &tick)?;
    function("all", &all)
}

/// `(name, body)` for every function one plot needs.
fn plot_functions(plot: &Plot) -> Vec<(String, String)> {
    let spec = &plot.spec;
    let id = &spec.id;
    let origin = spec.origin();
    let at = |cell: [i32; 3]| {
        let [x, y, z] = add(origin, cell);
        format!("{x} {y} {z}")
    };
    let mut functions = Vec::new();
    // tick → commands. Checks come before the actions of the same tick.
    let mut timeline: std::collections::BTreeMap<u64, String> = std::collections::BTreeMap::new();
    let mut skipped = 0;
    for check in &spec.case.checks {
        let (Expect::Blocks, Some(blocks)) = (&check.expect, &check.blocks) else {
            skipped += 1;
            continue;
        };
        let body = timeline.entry(check.tick).or_default();
        for (cell, state) in blocks {
            let cell: Vec<i32> = cell
                .split(',')
                .filter_map(|n| n.trim().parse().ok())
                .collect();
            let [x, y, z] = cell[..] else { continue };
            let what = format!("{id}: tick {} at {x},{y},{z} expected {state}", check.tick);
            let what = serde_json::to_string(&what).expect("a string serialises");
            writeln!(
                body,
                "execute unless block {} {state} run tellraw @a {what}",
                at([x, y, z])
            )
            .and_then(|()| {
                writeln!(
                    body,
                    "execute unless block {} {state} run scoreboard players add {id} oracle.fail 1",
                    at([x, y, z])
                )
            })
            .expect("writing to a string");
        }
    }
    for (index, action) in spec.case.actions.iter().enumerate() {
        for (tick, command) in commands(plot, action, index, &at, &mut functions) {
            let body = timeline.entry(tick).or_default();
            *body += &command;
            body.push('\n');
        }
    }

    // The block under the plot's sign doubles as its result light.
    let light = {
        let [x, y, z] = add(spec.chest, [1, -1, 0]);
        format!("{x} {y} {z}")
    };
    let setup = spec.case.setup;
    let mut tick = String::new();
    for (when, body) in timeline {
        let when = when + setup;
        writeln!(
            tick,
            "execute if score {id} oracle.t matches {when} run function oracle:{id}/at_{when}"
        )
        .expect("writing to a string");
        functions.push((format!("at_{when}"), body));
    }
    let end = spec.horizon + setup + 1;
    write!(
        tick,
        "execute if score {id} oracle.t matches {end} run return run function oracle:{id}/finish\n\
         scoreboard players add {id} oracle.t 1\n"
    )
    .expect("writing to a string");
    functions.push(("tick".to_string(), tick));

    let note = if skipped > 0 {
        format!(" ({skipped} checks need the full driver)")
    } else {
        String::new()
    };
    functions.push((
        "finish".to_string(),
        format!(
            "scoreboard players reset {id} oracle.t\n\
             execute if score {id} oracle.fail matches 0 run setblock {light} minecraft:lime_concrete\n\
             execute if score {id} oracle.fail matches 1.. run setblock {light} minecraft:red_concrete\n\
             execute if score {id} oracle.fail matches 0 run tellraw @a \"{id}: ok{note}\"\n"
        ),
    ));
    functions.push((
        "start".to_string(),
        format!(
            "scoreboard players set {id} oracle.fail 0\nscoreboard players set {id} oracle.t 0\n"
        ),
    ));
    let [dx, dy, dz] = spec.size().map(|n| n - 1);
    let clear: String = [
        "item",
        "armor_stand",
        "falling_block",
        "item_frame",
        "arrow",
        "wind_charge",
        "breeze_wind_charge",
    ]
    .iter()
    .map(|kind| {
        let [x, y, z] = origin;
        format!("kill @e[type=minecraft:{kind},x={x},y={y},z={z},dx={dx},dy={dy},dz={dz}]\n")
    })
    .collect();
    functions.push((
        "reset".to_string(),
        format!(
            "scoreboard players reset {id} oracle.t\n{clear}\
             place template oracle:{id} {}\nsetblock {light} minecraft:gray_concrete\n",
            at([0; 3])
        ),
    ));
    functions
}

/// One action as timed commands. A click has no command, so its *effect* is
/// written instead, and the block it hangs on is swapped out and back because
/// a lever also updates that block's neighbours.
fn commands(
    plot: &Plot,
    action: &Action,
    index: usize,
    at: &dyn Fn([i32; 3]) -> String,
    functions: &mut Vec<(String, String)>,
) -> Vec<(u64, String)> {
    let id = &plot.spec.id;
    let tick = action.tick;
    if let (Some(pos), Some(state)) = (action.place, &action.state) {
        return vec![(tick, format!("setblock {} {state}", at(pos)))];
    }
    if let Some(stack) = &action.insert {
        let (slot, count) = (stack.slot, stack.count);
        let what = if count == 0 {
            "minecraft:air".into()
        } else {
            format!("{} {count}", stack.id)
        };
        let here = at(stack.at);
        let mut command = format!("item replace block {here} container.{slot} with {what}");
        // A hopper does not announce an item set by command; changing its data
        // does. A cooldown of 1 runs out in time for the tick about to happen.
        if plot.block(stack.at).starts_with("minecraft:hopper") {
            command += &format!("\ndata merge block {here} {{TransferCooldown:1}}");
        }
        return vec![(tick, command)];
    }
    if let Some(stack) = &action.drop {
        let pos: Vec<String> = (0..3)
            .map(|i| format!("{:?}", stack.at[i] + f64::from(plot.spec.origin()[i])))
            .collect();
        return vec![(
            tick,
            format!(
                "summon minecraft:item {} {{Item:{{id:\"{}\",count:{}}},PickupDelay:10s,Motion:[0.0d,0.0d,0.0d]}}",
                pos.join(" "),
                stack.id,
                stack.count
            ),
        )];
    }
    if let Some(pos) = action.stand {
        let [x, y, z] = add(plot.spec.origin(), pos);
        return vec![(
            tick,
            format!("summon minecraft:armor_stand {x}.5 {y} {z}.5"),
        )];
    }
    if let Some(arrow) = &action.arrow {
        let pos: Vec<String> = (0..3)
            .map(|i| format!("{:?}", arrow.at[i] + f64::from(plot.spec.origin()[i])))
            .collect();
        let [vx, vy, vz] = arrow.motion;
        let owner = arrow
            .owner
            .map(|[a, b, c, d]| format!(",Owner:[I;{a},{b},{c},{d}]"))
            .unwrap_or_default();
        return vec![(
            tick,
            format!(
                "summon minecraft:arrow {} {{Motion:[{vx:?}d,{vy:?}d,{vz:?}d]{owner}}}",
                pos.join(" ")
            ),
        )];
    }
    if let Some(wc) = &action.wind_charge {
        let pos: Vec<String> = (0..3)
            .map(|i| format!("{:?}", wc.at[i] + f64::from(plot.spec.origin()[i])))
            .collect();
        let [vx, vy, vz] = wc.motion;
        return vec![(
            tick,
            format!(
                "summon {} {} {{Motion:[{vx:?}d,{vy:?}d,{vz:?}d],acceleration_power:0.0d}}",
                wc.kind,
                pos.join(" ")
            ),
        )];
    }
    let Some(pos) = action.use_pos else {
        return Vec::new();
    };
    let state = plot.block(pos);
    let (steps, release) = clicked(&state);
    let cases = |steps: Vec<(String, String)>| -> String {
        let here = at(pos);
        steps
            .iter()
            .map(|(from, to)| {
                format!("execute if block {here} {from} run return run setblock {here} {to}\n")
            })
            .collect()
    };
    let mut poke = String::new();
    if let Some(support) = support(&state).map(|offset| add(pos, offset)) {
        let block = plot.block(support);
        // Only a plain block can be swapped without losing anything.
        if !block.contains('[') && block != "minecraft:air" {
            let twin = if block == "minecraft:andesite" {
                "diorite"
            } else {
                "andesite"
            };
            poke = format!(
                "setblock {0} minecraft:{twin}\nsetblock {0} {block}\n",
                at(support)
            );
        }
    }
    let name = format!("click_{index}");
    functions.push((name.clone(), cases(steps)));
    let mut out = vec![(
        tick,
        format!("function oracle:{id}/{name}\n{poke}")
            .trim_end()
            .to_string(),
    )];
    if let Some((after, steps)) = release {
        let name = format!("release_{index}");
        functions.push((name.clone(), cases(steps)));
        out.push((
            tick + after - 1,
            format!("function oracle:{id}/{name}\n{poke}")
                .trim_end()
                .to_string(),
        ));
    }
    out
}

type Steps = Vec<(String, String)>;

/// What an empty-handed click turns `state` into, as `(from, to)` cases, and
/// for a button how long until it undoes itself.
fn clicked(state: &str) -> (Steps, Option<(u64, Steps)>) {
    let (name, props) = split_state(state);
    // Everything the click leaves alone, pinned by what is free to vary.
    let with = |changes: &[(&str, &str)]| {
        let kept = props
            .iter()
            .copied()
            .filter(|(key, _)| !changes.iter().any(|(k, _)| k == key));
        render_state(
            name,
            kept.chain(changes.iter().copied()).collect::<Vec<_>>(),
        )
    };
    let flip = |key: &str| {
        vec![
            (with(&[(key, "false")]), with(&[(key, "true")])),
            (with(&[(key, "true")]), with(&[(key, "false")])),
        ]
    };
    if name == "minecraft:lever" {
        return (flip("powered"), None);
    }
    if name.ends_with("_button") {
        let stone = matches!(
            name,
            "minecraft:stone_button" | "minecraft:polished_blackstone_button"
        );
        let mut press = flip("powered");
        let release = press.split_off(1);
        return (press, Some((if stone { 20 } else { 30 }, release)));
    }
    if name == "minecraft:note_block" {
        let cases = (0..25).flat_map(|note| {
            let (from, to) = (note.to_string(), ((note + 1) % 25).to_string());
            ["false", "true"].map(|p| {
                (
                    with(&[("note", &from), ("powered", p)]),
                    with(&[("note", &to), ("powered", p)]),
                )
            })
        });
        return (cases.collect(), None);
    }
    if name == "minecraft:redstone_wire" {
        let shape = |side: &'static str| ["east", "north", "south", "west"].map(|key| (key, side));
        let cases = (0..16).flat_map(|power| {
            let power = power.to_string();
            let state = |side| {
                let mut props = shape(side).to_vec();
                props.push(("power", power.as_str()));
                with(&props)
            };
            [
                (state("side"), state("none")),
                (state("none"), state("side")),
            ]
        });
        return (cases.collect(), None);
    }
    if props.iter().any(|(key, _)| *key == "open") {
        let cases = ["false", "true"].into_iter().flat_map(|powered| {
            [("false", "true"), ("true", "false")].map(|(from, to)| {
                (
                    with(&[("open", from), ("powered", powered)]),
                    with(&[("open", to), ("powered", powered)]),
                )
            })
        });
        return (cases.collect(), None);
    }
    (Vec::new(), None)
}

/// Where a lever or button hangs.
fn support(state: &str) -> Option<[i32; 3]> {
    let (_, props) = split_state(state);
    let get = |key: &str| props.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
    Some(match (get("face")?, get("facing")?) {
        ("floor", _) => [0, -1, 0],
        ("ceiling", _) => [0, 1, 0],
        (_, "north") => [0, 0, 1],
        (_, "south") => [0, 0, -1],
        (_, "east") => [-1, 0, 0],
        _ => [1, 0, 0],
    })
}

/// Whether the vanilla driver can reproduce this plot's setup, and why not.
pub fn drivable(plot: &Plot) -> Result<(), String> {
    let case = &plot.spec.case;
    if case.random_ticks > 0 {
        return Err("random ticks cannot be seeded in vanilla".to_string());
    }
    if case.settle != SettleMode::InWorld {
        return Err("only plots that settle \"in-world\" run where they stand".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_becomes_its_effect() {
        let (steps, release) = clicked("minecraft:lever[face=floor,facing=north,powered=false]");
        assert_eq!(
            steps[0].1,
            "minecraft:lever[face=floor,facing=north,powered=true]"
        );
        assert!(release.is_none());
        let (press, release) = clicked("minecraft:oak_button[face=wall,facing=east,powered=false]");
        assert_eq!((press.len(), release.expect("springs back").0), (1, 30));
        let (notes, _) = clicked("minecraft:note_block[instrument=harp,note=3,powered=false]");
        assert_eq!(notes.len(), 50);
        assert!(notes
            .iter()
            .any(|(from, to)| from.contains("note=24") && to.contains("note=0,")));
    }
}
