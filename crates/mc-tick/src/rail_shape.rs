//! `RailState`: how a plain rail picks its shape at a junction.

use crate::components::PowerSource;
use crate::minecart::RailShape;
use crate::pos::{Dir, Pos};
use crate::state::StateId;
use crate::{TickCtx, World};

struct RailState {
    pos: Pos,
    /// Powered, detector and activator rails cannot curve.
    straight: bool,
    connections: Vec<Pos>,
}

/// The rail at `pos`, or one block above or below it.
fn find<P: PowerSource>(power: &P, world: &World, pos: Pos) -> Option<RailState> {
    [pos, pos.offset(Dir::Up), pos.offset(Dir::Down)]
        .into_iter()
        .find_map(|pos| {
            let (shape, straight) = power.rail_shape(world, pos)?;
            Some(RailState { pos, straight, connections: connections(pos, shape) })
        })
}

fn is_rail<P: PowerSource>(power: &P, world: &World, pos: Pos) -> bool {
    power.rail_shape(world, pos).is_some()
}

fn connections(pos: Pos, shape: RailShape) -> Vec<Pos> {
    let up = |dir: Dir| pos.offset(dir).offset(Dir::Up);
    let at = |dir: Dir| pos.offset(dir);
    use Dir::{East, North, South, West};
    match shape {
        RailShape::NorthSouth => vec![at(North), at(South)],
        RailShape::EastWest => vec![at(West), at(East)],
        RailShape::AscendingEast => vec![at(West), up(East)],
        RailShape::AscendingWest => vec![up(West), at(East)],
        RailShape::AscendingNorth => vec![up(North), at(South)],
        RailShape::AscendingSouth => vec![at(North), up(South)],
        RailShape::SouthEast => vec![at(East), at(South)],
        RailShape::SouthWest => vec![at(West), at(South)],
        RailShape::NorthWest => vec![at(West), at(North)],
        RailShape::NorthEast => vec![at(East), at(North)],
    }
}

/// Which of the four sides lead somewhere.
#[derive(Clone, Copy)]
struct Sides {
    north: bool,
    south: bool,
    west: bool,
    east: bool,
}

impl Sides {
    fn of(mut leads: impl FnMut(Dir) -> bool) -> Self {
        Sides {
            north: leads(Dir::North),
            south: leads(Dir::South),
            west: leads(Dir::West),
            east: leads(Dir::East),
        }
    }

    /// The curve joining exactly two adjacent sides.
    fn curve(self) -> Option<RailShape> {
        match (self.north, self.south, self.west, self.east) {
            (false, true, false, true) => Some(RailShape::SouthEast),
            (false, true, true, false) => Some(RailShape::SouthWest),
            (true, false, true, false) => Some(RailShape::NorthWest),
            (true, false, false, true) => Some(RailShape::NorthEast),
            _ => None,
        }
    }
}

/// Turn a flat straight shape into a slope when a rail waits a block up.
fn sloped<P: PowerSource>(power: &P, world: &World, pos: Pos, shape: RailShape) -> RailShape {
    let climbs = |dir: Dir| is_rail(power, world, pos.offset(dir).offset(Dir::Up));
    match shape {
        RailShape::NorthSouth if climbs(Dir::South) => RailShape::AscendingSouth,
        RailShape::NorthSouth if climbs(Dir::North) => RailShape::AscendingNorth,
        RailShape::EastWest if climbs(Dir::West) => RailShape::AscendingWest,
        RailShape::EastWest if climbs(Dir::East) => RailShape::AscendingEast,
        shape => shape,
    }
}

impl RailState {
    fn leads_to(&self, pos: Pos) -> bool {
        self.connections.iter().any(|c| c.x == pos.x && c.z == pos.z)
    }

    /// Keep only the connections answered from the other end.
    fn remove_soft_connections<P: PowerSource>(&mut self, power: &P, world: &World) {
        let pos = self.pos;
        self.connections = self
            .connections
            .iter()
            .filter_map(|&at| find(power, world, at).filter(|r| r.leads_to(pos)).map(|r| r.pos))
            .collect();
    }

    fn can_connect_to(&self, pos: Pos) -> bool {
        self.leads_to(pos) || self.connections.len() != 2
    }

    fn connect_to<P: PowerSource>(mut self, power: &P, ctx: &mut TickCtx<'_>, other: Pos) {
        self.connections.push(other);
        let sides = Sides::of(|dir| self.leads_to(self.pos.offset(dir)));
        let shape = if let Some(curve) = sides.curve().filter(|_| !self.straight) {
            curve
        } else if sides.west || sides.east {
            RailShape::EastWest
        } else {
            RailShape::NorthSouth
        };
        write(ctx, self.pos, sloped(power, ctx.world, self.pos, shape));
    }
}

fn write(ctx: &mut TickCtx<'_>, pos: Pos, shape: RailShape) {
    let Some(descriptor) = ctx.states.descriptor(ctx.world.get(pos)) else {
        return;
    };
    let turned = crate::vanilla::Descriptor::parse(descriptor).with("shape", shape.name());
    if let Some(state) = ctx.states.get(&turned) {
        ctx.set(pos, state);
    }
}

/// Whether exactly three sides of `pos` have a rail.
pub(crate) fn is_switch<P: PowerSource>(power: &P, world: &World, pos: Pos) -> bool {
    let near = |dir: Dir| {
        let at = pos.offset(dir);
        [at, at.offset(Dir::Up), at.offset(Dir::Down)].into_iter().any(|at| is_rail(power, world, at))
    };
    [Dir::North, Dir::South, Dir::West, Dir::East].into_iter().filter(|&d| near(d)).count() == 3
}

/// `BaseRailBlock.onPlace` -> `RailState.place(hasSignal, initialPlace=true)`:
/// connect a newly placed (or piston-landed) plain rail to compatible
/// neighboring rails, allowing adjacent straight rails to tilt into slopes.
pub(crate) fn place_rail<P: PowerSource>(
    power: &P,
    ctx: &mut TickCtx<'_>,
    pos: Pos,
    current: RailShape,
) {
    let sides = Sides::of(|dir| {
        find(power, ctx.world, pos.offset(dir)).is_some_and(|mut rail| {
            rail.remove_soft_connections(power, ctx.world);
            rail.can_connect_to(pos)
        })
    });
    let along = sides.north || sides.south;
    let across = sides.west || sides.east;
    let shape = sides.curve().unwrap_or(match (along, across) {
        (true, false) => RailShape::NorthSouth,
        (false, true) => RailShape::EastWest,
        (false, false) => current,
        (true, true) => {
            let curves = [
                (sides.south && sides.east, RailShape::SouthEast),
                (sides.south && sides.west, RailShape::SouthWest),
                (sides.north && sides.east, RailShape::NorthEast),
                (sides.north && sides.west, RailShape::NorthWest),
            ];
            let mut fitting = curves.iter().filter(|(fits, _)| *fits).map(|(_, shape)| *shape);
            if power.has_neighbor_signal(ctx.world, ctx.comparator_out, pos) {
                fitting.next_back()
            } else {
                fitting.next()
            }
            .unwrap_or(current)
        }
    });
    let shape = sloped(power, ctx.world, pos, shape);
    if shape != current {
        write(ctx, pos, shape);
    }
    for at in connections(pos, shape) {
        if let Some(mut rail) = find(power, ctx.world, at) {
            rail.remove_soft_connections(power, ctx.world);
            if rail.can_connect_to(pos) {
                rail.connect_to(power, ctx, pos);
            }
        }
    }
}

/// `RailBlock.updateState`: a plain rail with exactly three rails around it is
/// a switch, and turns with its power.
pub(crate) fn update_switch<P: PowerSource>(
    power: &P,
    ctx: &mut TickCtx<'_>,
    pos: Pos,
    current: RailShape,
) {
    if !is_switch(power, ctx.world, pos) {
        return;
    }
    let sides = Sides::of(|dir| {
        find(power, ctx.world, pos.offset(dir)).is_some_and(|mut rail| {
            rail.remove_soft_connections(power, ctx.world);
            rail.can_connect_to(pos)
        })
    });
    let along = sides.north || sides.south;
    let across = sides.west || sides.east;
    let shape = sides.curve().unwrap_or(match (along, across) {
        (true, false) => RailShape::NorthSouth,
        (false, true) => RailShape::EastWest,
        (false, false) => current,
        (true, true) => {
            // In the order vanilla tries them, the last that fits winning.
            let curves = [
                (sides.south && sides.east, RailShape::SouthEast),
                (sides.south && sides.west, RailShape::SouthWest),
                (sides.north && sides.east, RailShape::NorthEast),
                (sides.north && sides.west, RailShape::NorthWest),
            ];
            let mut fitting = curves.iter().filter(|(fits, _)| *fits).map(|(_, shape)| *shape);
            if power.has_neighbor_signal(ctx.world, ctx.comparator_out, pos) {
                fitting.next_back()
            } else {
                fitting.next()
            }
            .unwrap_or(current)
        }
    });
    let shape = sloped(power, ctx.world, pos, shape);
    if shape == current {
        return;
    }
    let before: StateId = ctx.world.get(pos);
    write(ctx, pos, shape);
    if ctx.world.get(pos) == before {
        return;
    }
    for at in connections(pos, shape) {
        if let Some(mut rail) = find(power, ctx.world, at) {
            rail.remove_soft_connections(power, ctx.world);
            if rail.can_connect_to(pos) {
                rail.connect_to(power, ctx, pos);
            }
        }
    }
}
