//! `TripWireHookBlock.calculateState`: two hooks, and the string between them.

use crate::behaviour::{BlockBehaviour, TickCtx};
use crate::pos::{Dir, Pos};
use crate::schedule::TickPriority;
use crate::state::StateId;
use crate::vanilla::Descriptor;

/// How far apart two hooks can be.
const REACH: i32 = 42;

const HOOK: &str = "minecraft:tripwire_hook";
const STRING: &str = "minecraft:tripwire";

/// A hook, or the string itself.
fn read(ctx: &TickCtx<'_>, state: StateId) -> Option<Descriptor> {
    let text = ctx.states.descriptor(state)?;
    text.starts_with(STRING).then(|| Descriptor::parse(text))
}

fn along(pos: Pos, dir: Dir, steps: i32) -> Pos {
    let (dx, dy, dz) = dir.delta();
    Pos::new(pos.x + dx * steps, pos.y + dy * steps, pos.z + dz * steps)
}

fn faces(hook: &Descriptor, dir: Dir) -> bool {
    hook.name == HOOK && hook.facing() == Some(dir)
}

fn write(ctx: &mut TickCtx<'_>, pos: Pos, state: &str) {
    if let Some(state) = ctx.states.get(state) {
        ctx.set(pos, state);
    }
}

fn hook_state(facing: Dir, attached: bool, powered: bool) -> String {
    let facing = facing.name();
    format!("{HOOK}[attached={attached},facing={facing},powered={powered}]")
}

/// `TripWireBlock.shouldConnectTo`: whether string joins `state` towards `dir`.
pub(crate) fn string_joins(ctx: &TickCtx<'_>, state: StateId, dir: Dir) -> bool {
    read(ctx, state).is_some_and(|d| d.name == STRING || faces(&d, dir.opposite()))
}

/// `TripWireBlock.updateSource`: the string at `pos` became `string`, so the
/// hooks south and west of it look again.
pub(crate) fn update_source(ctx: &mut TickCtx<'_>, pos: Pos, string: StateId) {
    let Some(string) = read(ctx, string) else {
        return;
    };
    for dir in [Dir::South, Dir::West] {
        for steps in 1..REACH {
            let at = along(pos, dir, steps);
            let Some(found) = read(ctx, ctx.world.get(at)) else {
                break;
            };
            if found.name == HOOK {
                if faces(&found, dir.opposite()) {
                    calculate(ctx, at, &found, false, true, Some((steps, &string)));
                }
                break;
            }
        }
    }
}

/// `source` is the string that changed, by its distance from the hook.
fn calculate(
    ctx: &mut TickCtx<'_>,
    pos: Pos,
    hook: &Descriptor,
    removed: bool,
    notify: bool,
    source: Option<(i32, &Descriptor)>,
) {
    let Some(facing) = hook.facing() else {
        return;
    };
    let was = (hook.flag("attached"), hook.flag("powered"));
    let mut attached = !removed;
    let mut powered = false;
    let mut receiver = 0;
    let mut strings: Vec<(Pos, Descriptor)> = Vec::new();
    for steps in 1..REACH {
        let at = along(pos, facing, steps);
        let mut found = read(ctx, ctx.world.get(at));
        if let Some(other) = found.as_ref().filter(|d| d.name == HOOK) {
            if faces(other, facing.opposite()) {
                receiver = steps;
            }
            break;
        }
        let changed = source.filter(|(far, _)| *far == steps);
        if let Some((_, string)) = changed {
            found = Some(string.clone());
        }
        let Some(string) = found else {
            attached = false;
            continue;
        };
        let armed = !string.flag("disarmed");
        powered |= armed && string.flag("powered");
        if changed.is_some() {
            ctx.schedule(pos, 10, TickPriority::Normal);
            attached &= armed;
        }
        strings.push((at, string));
    }
    attached &= receiver > 1;
    powered &= attached;

    if receiver > 0 {
        let at = along(pos, facing, receiver);
        let back = facing.opposite();
        write(ctx, at, &hook_state(back, attached, powered));
        notify_neighbours(ctx, at, back);
        let still = read(ctx, ctx.world.get(pos)).is_some_and(|d| d.name == HOOK);
        if !still {
            // Removed, or broken by the write above. The game forgets which
            // way the hook faced.
            let gone = Descriptor::parse(&hook_state(Dir::North, attached, powered));
            on_removed(ctx, pos, &gone);
            return;
        }
        click(ctx, at, (attached, powered), was);
    }
    click(ctx, pos, (attached, powered), was);
    if !removed {
        write(ctx, pos, &hook_state(facing, attached, powered));
        if notify {
            notify_neighbours(ctx, pos, facing);
        }
    }
    if was.0 != attached {
        let value = if attached { "true" } else { "false" };
        for (at, string) in strings.iter().filter(|_| receiver > 0) {
            if read(ctx, ctx.world.get(*at)).is_some() {
                write(ctx, *at, &string.with("attached", value));
            }
        }
    }
}

/// `TripWireHookBlock.emitState`: what a sensor hears, and the drawn pitch of a
/// string coming loose.
fn click(ctx: &mut TickCtx<'_>, pos: Pos, now: (bool, bool), was: (bool, bool)) {
    let up = match (now.1, was.1) {
        (true, false) => true,
        (false, true) => false,
        _ if now.0 != was.0 => now.0,
        _ => return,
    };
    if now.1 == was.1 && !up {
        ctx.draw_sound_pitch();
    }
    ctx.vibrate(pos, if up { crate::sculk::OPENS } else { crate::sculk::CLOSES });
}

fn notify_neighbours(ctx: &mut TickCtx<'_>, pos: Pos, facing: Dir) {
    ctx.update_neighbors_at(pos);
    ctx.update_neighbors_at(pos.offset(facing.opposite()));
}

fn on_removed(ctx: &mut TickCtx<'_>, pos: Pos, hook: &Descriptor) {
    if hook.flag("attached") || hook.flag("powered") {
        calculate(ctx, pos, hook, true, false, None);
    }
    if let Some(facing) = hook.facing().filter(|_| hook.flag("powered")) {
        notify_neighbours(ctx, pos, facing);
    }
}

/// A tripwire hook.
pub(crate) struct Hook {
    pub(crate) state: Descriptor,
}

impl BlockBehaviour for Hook {
    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        calculate(ctx, pos, &self.state, false, true, None);
    }

    fn on_removed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        on_removed(ctx, pos, &self.state);
    }

    fn name(&self) -> &'static str {
        "tripwire_hook"
    }
}
