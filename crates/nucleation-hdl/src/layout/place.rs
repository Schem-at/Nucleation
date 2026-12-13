//! Lower row truth tables to ordinary PLA columns. Input tracks are pinned
//! by the panel, while two separate lanes return to the panel and the next row.
use super::solve::{Plan, Row};
use crate::{
    logic::{qm, Compiler},
    pla::{repeater, Pla, Stage, CH, DUST, Y_LANE},
    Build, HdlError,
};
use std::collections::BTreeMap;

type Point = (i32, i32, i32);
const PITCH: i32 = Y_LANE + 1;
const RAIL_PAIR: i32 = 6;
const LEVER: &str = "minecraft:lever[face=wall,facing=west,powered=false]";
const LAMP: &str = "minecraft:redstone_lamp[lit=false]";

#[derive(Default)]
pub(super) struct Placement {
    pub build: Build,
    pub inputs: BTreeMap<String, Point>,
    pub probes: BTreeMap<String, Point>,
}

fn terms(table: &[bool], vars: &[String]) -> Result<Vec<Vec<String>>, HdlError> {
    let ones: Vec<_> = table
        .iter()
        .enumerate()
        .filter_map(|(i, &v)| v.then_some(i))
        .collect();
    if ones.is_empty() || ones.len() == table.len() {
        return Err(HdlError::Layout(
            "a constant panel output needs a fixed driver".into(),
        ));
    }
    Ok(qm(&ones, vars.len())
        .into_iter()
        .map(|term| {
            term.into_iter()
                .map(|(v, pol)| {
                    if pol == 1 {
                        vars[v].clone()
                    } else {
                        format!("{}.n", vars[v])
                    }
                })
                .collect()
        })
        .collect())
}

fn link(i: usize) -> String {
    format!("@row{i}")
}
fn track(n: usize) -> i32 {
    n as i32 * RAIL_PAIR
}

fn prepare(plan: &Plan, comp: &Compiler, i: usize, r: &Row) -> Result<Pla, HdlError> {
    let mut pins: Vec<_> = r.pins.iter().map(|(x, n)| (*x, comp.vid(n, 1))).collect();
    if r.incoming {
        pins.push((plan.tracks - 1, link(i - 1)));
    }
    let vars: Vec<_> = pins.iter().map(|(_, s)| s.clone()).collect();
    let mut nodes = vec![(0, vec![(comp.vid(&r.output, 1), terms(&r.table, &vars)?)])];
    if let Some(table) = &r.onward {
        nodes.push((1, vec![(link(i), terms(table, &vars)?)]));
    }
    let stage = Stage {
        name: format!("row{i}"),
        local: true,
        nodes,
        inverters: vars
            .iter()
            .map(|n| (0, n.clone(), format!("{n}.n")))
            .collect(),
        ext: vars.iter().map(|n| (0, n.clone(), 0)).collect(),
        levers: vec![],
        stride: None,
        seq: vec![],
    };
    let mut p = Pla::new(vec![stage])?;
    let stage = &mut p.stages[0];
    // Keep empty columns empty. A sparse row must line up with full rows.
    for (col, net) in pins {
        stage.slot.insert(format!("{net}.n"), 2 * col as i32 + 1);
        stage.slot.insert(net, 2 * col as i32);
    }
    for g in stage.geom.values_mut() {
        let last = g
            .terms
            .iter()
            .flatten()
            .map(|n| stage.slot[n])
            .max()
            .unwrap();
        g.lane = (3 * last + 5).max(track(plan.tracks - 1) + 5);
        g.gate = g.lane - 1;
    }
    Ok(p)
}

impl Placement {
    fn put(&mut self, p: Point, s: &str) -> Result<(), HdlError> {
        if let Some(prev) = self.build.cells.insert(p, s.into()) {
            return Err(HdlError::Layout(format!(
                "panel collision at {p:?} between {prev} and {s}"
            )));
        }
        Ok(())
    }
    // Coordinates within PLA stages start one block behind the lever face.
    fn wire(
        &mut self,
        (x, y, z): Point,
        buffer: bool,
        label: &str,
        color: &str,
    ) -> Result<(), HdlError> {
        self.put((x + 1, y - 1, z), color)?;
        let p = (x + 1, y, z);
        if buffer {
            self.put(p, &repeater("east"))
        } else {
            self.build.labels.insert(p, label.to_owned());
            self.put(p, DUST)
        }
    }
    fn lamp(&mut self, y: i32, z: i32, signal: String, color: &str) -> Result<(), HdlError> {
        self.put((0, y, z), LAMP)?;
        self.put((0, y - 1, z), color)?;
        self.probes.insert(signal, (2, y, z));
        Ok(())
    }
    // A downward step per block on the way to the front-panel repeater.
    fn front(&mut self, signal: String, (x, h, z): Point, y: i32) -> Result<(), HdlError> {
        let color = "minecraft:lime_concrete";
        for j in 0..x {
            self.wire(
                (j, y + j.clamp(1, h), z),
                j == 0 || j == x - 1,
                &signal,
                color,
            )?;
        }
        self.lamp(y + 1, z, signal, color)
    }
    fn upward(
        &mut self,
        signal: String,
        (x, h, z): Point,
        y: i32,
        target_z: i32,
        terminal: bool,
        far_x: i32,
    ) -> Result<(), HdlError> {
        let color = "minecraft:orange_concrete";
        let high = y + PITCH + 1;
        let low = y + h;
        let turn = CH[1];
        let rise = high - low;
        // The furthest product column is one dust step from the lane.
        // Count through the bend to the last dust before the landing
        // repeater. Only longer runs need a buffer at the source.
        let dust = 2 + far_x - turn + (z - target_z - 3).max(0);
        for j in (turn..x).rev() {
            let dy = if terminal {
                (turn + rise - j).max(0)
            } else {
                0
            };
            self.wire(
                (j, low + dy, z),
                (terminal || dust > 15) && j == x - 1,
                &signal,
                color,
            )?;
        }
        if terminal {
            for k in z + 1..=target_z {
                self.wire((turn, high, k), false, &signal, color)?;
            }
            for j in 0..turn {
                self.wire((j, high, target_z), j == 0, &signal, color)?;
            }
            self.lamp(high, target_z, signal, color)
        } else {
            for k in (target_z + 1..z).rev() {
                if k == target_z + 2 {
                    self.put((turn + 1, high - 1, k), color)?;
                    self.put((turn + 1, high, k), &repeater("south"))?;
                } else {
                    self.wire((turn, low + (z - k).min(rise), k), false, &signal, color)?;
                }
            }
            Ok(())
        }
    }
}

pub(super) fn emit(plan: &Plan, comp: &Compiler) -> Result<Placement, HdlError> {
    let mut rows = Vec::new();
    let mut output_z = track(plan.tracks) + 2;
    for (i, r) in plan.rows.iter().enumerate() {
        let p = prepare(plan, comp, i, r)?;
        if let Some(g) = p.stages[0].geom.get(&link(i)) {
            // A return lane and its gate must clear the other lane by one.
            output_z = output_z.max(g.lane + 3);
        }
        rows.push(p);
    }
    let mut out = Placement::default();
    for (i, (mut p, r)) in rows.into_iter().zip(&plan.rows).enumerate() {
        let offset = i as i32 * PITCH;
        let pos = |(x, y, z): Point| (x + 1, y + offset, z);
        let po = comp.vid(&r.output, 1);
        let g = p.stages[0].geom.get_mut(&po).unwrap();
        g.gate = output_z - 1;
        g.lane = output_z;
        let mut order = Vec::new();
        if r.onward.is_some() {
            order.push(link(i));
        }
        order.push(po.clone());
        let incoming = r.incoming.then(|| link(i - 1));
        p.build_panel_row(&order, incoming.as_deref())?;
        for (col, name) in &r.pins {
            let z = track(*col);
            let color = [
                "minecraft:cyan_concrete",
                "minecraft:pink_concrete",
                "minecraft:yellow_concrete",
            ][*col];
            for h in 0..=1 {
                p.b.force(0, h, z, color);
                out.put(pos((0, h, z + 1)), color)?;
            }
            p.b.labels.remove(&(0, 1, z));
            let lever = (0, offset + 1, z);
            out.put(lever, LEVER)?;
            out.inputs.insert(name.clone(), lever);
            let vid = comp.vid(name, 1);
            let probe = pos(p.probe[&vid]);
            out.probes.insert(vid, probe);
            out.probes.insert(comp.rail_of(name), probe);
        }
        for (cell, state) in p.b.cells {
            out.put(pos(cell), &state)?;
        }
        out.build
            .labels
            .extend(p.b.labels.into_iter().map(|(cell, s)| (pos(cell), s)));
        out.front(po.clone(), p.probe[&po], offset)?;
        if r.onward.is_some() {
            let id = link(i);
            let src = p.probe[&id];
            let far_x = src.0 + 2 * (p.stages[0].geom[&id].terms.len() as i32 - 1);
            if i + 1 == plan.rows.len() {
                let top = comp.vid(plan.top.as_ref().unwrap(), 1);
                out.upward(top, src, offset, output_z, true, far_x)?;
            } else {
                out.probes.insert(id.clone(), pos(src));
                out.upward(id, src, offset, track(plan.tracks - 1), false, far_x)?;
            }
        }
    }
    Ok(out)
}
