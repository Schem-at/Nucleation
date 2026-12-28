use super::environment::max_stack;
use super::{
    code_to_dir, dir_code, wire_shape_index, VanillaRules, INFO_COMPARATOR, INFO_CONDUCTOR,
    INFO_DIODE, INFO_FULL_CUBE, INFO_LIT_WIRE, INFO_POWERED, INFO_REDSTONE_BLOCK,
    INFO_SIGNAL_SOURCE, INFO_STRONG_POWERED, INFO_STURDY_UP, INFO_WIRE, INFO_WIRE_CONNECTED,
    SHIFT_EMIT_EXCEPT, SHIFT_EMIT_ONLY, SHIFT_FACING, SHIFT_LEVEL, SHIFT_STRONG_INTO,
    SHIFT_WIRE_SIDES,
};
use crate::components::{CrossKind, PowerSource};
use crate::piston::{Movability, Sticky};
use crate::pos::{Dir, Pos};
use crate::state::{StateId, StateRegistry};
use crate::world::World;
use std::sync::Arc;

impl VanillaRules {
    #[inline]
    pub(crate) fn has_power_info(&self) -> bool {
        !self.power_info.is_empty()
    }

    #[inline(always)]
    pub(crate) fn info(&self, state: StateId) -> u32 {
        self.power_info.get(state.raw() as usize).copied().unwrap_or(0)
    }

    #[inline(always)]
    pub(crate) fn power_info_slice(&self) -> &[u32] {
        &self.power_info
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline(always)]
    pub(crate) fn is_sticky_state(&self, state: StateId) -> bool {
        let f = self
            .movability_flags
            .get(state.raw() as usize)
            .copied()
            .unwrap_or(0);
        (f & (crate::piston::MOV_SLIME | crate::piston::MOV_HONEY)) != 0
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn power_info_arc(&self) -> Arc<[u32]> {
        self.power_info.clone()
    }

    #[inline]
    pub(crate) fn wire_shape_code_of(&self, state: StateId) -> u8 {
        self.wire_shape_code
            .get(state.raw() as usize)
            .copied()
            .unwrap_or(u8::MAX)
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn has_all_wire_powers(&self, shape_code: u8) -> bool {
        if shape_code >= 81 {
            return false;
        }
        (0usize..16).all(|p| {
            self.wire_shapes
                .get(p * 81 + usize::from(shape_code))
                .copied()
                .flatten()
                .is_some()
        })
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn wire_state_by_code(&self, power: u8, shape_code: u8) -> StateId {
        self.wire_shapes[usize::from(power) * 81 + usize::from(shape_code)]
            .expect("verified all 16 wire powers")
    }

    #[inline]
    pub(crate) fn wire_connects(&self, state: StateId, dir: Dir) -> bool {
        if let Some(faces) = self.wire_faces.get(state.raw() as usize) {
            return faces.connects & (1 << dir as u8) != 0;
        }
        // Synthetic rules can be constructed without a vanilla registry.
        self.wires.contains_key(&state) || self.signal_sources.contains(&state)
    }

    #[inline]
    pub(crate) fn sturdy_face(&self, state: StateId, face: Dir) -> bool {
        if let Some(faces) = self.wire_faces.get(state.raw() as usize) {
            return faces.sturdy & (1 << face as u8) != 0;
        }
        self.full_cubes.contains(&state)
    }

    pub(super) fn build_power_info(&mut self, state_count: usize) {
        let mut table = vec![0u32; state_count];
        let mut shape_code = vec![u8::MAX; state_count];
        for raw in 0..state_count {
            let id = StateId(raw as u16);
            let mut bits = 0u32;
            if self.conductors.contains(&id) {
                bits |= INFO_CONDUCTOR;
            }
            if let Some(&(power, sides)) = self.wires.get(&id) {
                bits |= INFO_WIRE | (u32::from(power & 15) << SHIFT_LEVEL);
                if power > 0 {
                    bits |= INFO_LIT_WIRE;
                }
                shape_code[raw] = wire_shape_index(0, sides) as u8;
                let mut side_mask = 0u32;
                for (idx, side) in sides.into_iter().enumerate() {
                    if side.connected() {
                        side_mask |= 1u32 << idx;
                    }
                }
                if side_mask != 0 {
                    bits |= INFO_WIRE_CONNECTED | (side_mask << SHIFT_WIRE_SIDES);
                }
            }
            if self.powered.contains(&id) {
                bits |= INFO_POWERED;
                if self.comparators.contains(&id) {
                    bits |= INFO_COMPARATOR;
                } else {
                    let level = self.analog_emission.get(&id).copied().unwrap_or(15);
                    bits |= u32::from(level & 15) << SHIFT_LEVEL;
                }
            }
            if self.redstone_blocks.contains(&id) {
                bits |= INFO_REDSTONE_BLOCK;
            }
            if self.signal_sources.contains(&id) {
                bits |= INFO_SIGNAL_SOURCE;
            }
            if self.sturdy_up.contains(&id) {
                bits |= INFO_STURDY_UP;
            }
            if self.full_cubes.contains(&id) {
                bits |= INFO_FULL_CUBE;
            }
            if let Some(&dir) = self.strong_into.get(&id) {
                bits |= dir_code(dir) << SHIFT_STRONG_INTO;
                if bits & INFO_POWERED != 0 {
                    bits |= INFO_STRONG_POWERED;
                }
            }
            if let Some(&dir) = self.emit_only.get(&id) {
                bits |= dir_code(dir) << SHIFT_EMIT_ONLY;
            }
            if let Some(&dir) = self.emit_except.get(&id) {
                bits |= dir_code(dir) << SHIFT_EMIT_EXCEPT;
            }
            if let Some(&dir) = self.diodes.get(&id) {
                bits |= INFO_DIODE | (dir_code(dir) << SHIFT_FACING);
            }
            table[raw] = bits;
        }
        self.wire_shape_code = shape_code;
        let mut mov = vec![0u8; state_count];
        for (raw, slot) in mov.iter_mut().enumerate() {
            let id = StateId(raw as u16);
            let mut f = 0u8;
            if id == StateId::AIR {
                f |= crate::piston::MOV_EMPTY;
            } else if !self.immovable.contains(&id) {
                f |= crate::piston::MOV_MOVABLE;
            }
            if self.destroyed_by_push.contains(&id) {
                f |= crate::piston::MOV_DESTROYS;
            }
            if self.push_only.contains(&id) {
                f |= crate::piston::MOV_PUSH_ONLY;
            }
            if self.slime.contains(&id) {
                f |= crate::piston::MOV_SLIME;
            } else if self.honey.contains(&id) {
                f |= crate::piston::MOV_HONEY;
            }
            if self.moving_pistons.contains(&id) {
                f |= crate::piston::MOV_MOVING_PISTON;
            }
            if self.shulker_boxes.contains(&id) {
                f |= crate::piston::MOV_SHULKER;
            }
            *slot = f;
        }
        self.movability_flags = mov;
        let mut pr_table = vec![None; state_count];
        let mut extra = vec![0u8; state_count];
        let mut analog_kind = vec![0u8; state_count];
        let mut container_slots_table = vec![0u16; state_count];
        let mut composter_level_table = vec![u8::MAX; state_count];
        for raw in 0..state_count {
            let id = StateId(raw as u16);
            pr_table[raw] = self.powered_rails.get(&id).copied();
            if let Some(&lvl) = self.composters.get(&id) {
                composter_level_table[raw] = lvl;
            }
            let mut ef = 0u8;
            if self.scaffold_supports.contains(&id) || self.moving_pistons.contains(&id) {
                ef |= 1 << 0;
            }
            if self.hoppers.contains(&id) {
                ef |= 1 << 1;
            }
            if self.crafters.contains(&id) {
                ef |= 1 << 2;
            }
            extra[raw] = ef;
            if let Some(&slots) = self.containers.get(&id) {
                container_slots_table[raw] = slots.min(u32::from(u16::MAX)) as u16;
            }
            analog_kind[raw] = if let Some(&lvl) = self.state_analog.get(&id) {
                lvl.min(15) + 1
            } else if self.kept_signals.contains(&id) {
                22
            } else if self.jukeboxes.contains(&id) {
                20
            } else if self.crafters.contains(&id) {
                19
            } else if self.detector_rails.contains(&id) {
                21
            } else if self.sensors.contains(&id) {
                23
            } else if self.lidded_chests.contains(&id) || self.chest_halves.contains_key(&id) {
                18
            } else if container_slots_table[raw] > 0 {
                17
            } else {
                0
            };
        }
        self.powered_rail_table = pr_table;
        self.extra_flags = extra;
        self.analog_kind = analog_kind;
        self.container_slots_table = container_slots_table;
        self.composter_level_table = composter_level_table;
        let mut finfo = vec![0u8; state_count];
        let mut wet_table = vec![StateId::AIR; state_count];
        for (raw, slot) in finfo.iter_mut().enumerate() {
            let id = StateId(raw as u16);
            let mut b = 0u8;
            if let Some(&wk) = self.waters.get(&id) {
                b |= match wk {
                    crate::fluid::WaterKind::Flowing(a) => a & 7,
                    crate::fluid::WaterKind::Source => crate::fluid::FLUID_CODE_SOURCE,
                    crate::fluid::WaterKind::Falling => crate::fluid::FLUID_CODE_FALLING,
                };
            }
            if self.full_cubes.contains(&id) {
                b |= crate::fluid::FLUID_SOLID;
            }
            if self.fluid_floors.contains(&id) {
                b |= crate::fluid::FLUID_FLOOR;
            }
            if let Some(&wet) = self.waterlog_wet.get(&id) {
                b |= crate::fluid::FLUID_WATERLOGGABLE;
                wet_table[raw] = wet;
            }
            if id == StateId::AIR || self.washable.contains(&id) {
                b |= crate::fluid::FLUID_OPEN;
            }
            *slot = b;
        }
        self.fluid_info = finfo;
        self.waterlog_wet_table = wet_table;
        #[cfg(not(feature = "live-wire-plans"))]
        { self.power_info = table; }
        #[cfg(feature = "live-wire-plans")]
        { self.power_info = table.into(); }
    }

    #[inline]
    fn emitted_info(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        info: u32,
        toward: Dir,
        with_wires: bool,
    ) -> u8 {
        if info & INFO_POWERED != 0 {
            let tc = dir_code(toward);
            let only = (info >> SHIFT_EMIT_ONLY) & 7;
            let except = (info >> SHIFT_EMIT_EXCEPT) & 7;
            if (only == 0 || only == tc) && (except == 0 || except != tc) {
                return if info & INFO_COMPARATOR != 0 {
                    outs.get(&pos).copied().unwrap_or(0)
                } else {
                    ((info >> SHIFT_LEVEL) & 15) as u8
                };
            }
        }
        if !with_wires || (info & INFO_WIRE == 0) {
            return 0;
        }
        let power = ((info >> SHIFT_LEVEL) & 15) as u8;
        if power > 0 {
            match toward {
                Dir::Down => return power,
                Dir::Up => return 0,
                side => {
                    if crate::wire::connects_toward_fast(
                        self,
                        world,
                        pos,
                        info & INFO_WIRE_CONNECTED != 0,
                        side,
                    ) {
                        return power;
                    }
                }
            }
        }
        0
    }

    /// What the block at `pos` emits toward `toward` on its own — vanilla's
    /// `BlockState.getSignal`, plus dust's own emission rules.
    ///
    /// `with_wires` is `shouldSignal`: the dust evaluator turns wire
    /// contributions off while computing a wire's own target, which is what
    /// stops a wire feeding on the floor block it powers.
    fn emitted(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
        with_wires: bool,
    ) -> u8 {
        self.emitted_state(world, outs, pos, world.get(pos), toward, with_wires)
    }

    #[inline]
    fn emitted_state(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        state: StateId,
        toward: Dir,
        with_wires: bool,
    ) -> u8 {
        if state == StateId::AIR {
            return 0;
        }
        if !self.power_info.is_empty() {
            return self.emitted_info(world, outs, pos, self.info(state), toward, with_wires);
        }
        if self.powered.contains(&state)
            && self
                .emit_only
                .get(&state)
                .is_none_or(|only| *only == toward)
            && self
                .emit_except
                .get(&state)
                .is_none_or(|except| *except != toward)
        {
            // A comparator emits its **stored block-entity strength**, not a
            // flat 15 — and a freshly placed one holds 0 even while its block
            // state says `powered=true`.
            return if self.comparators.contains(&state) {
                outs.get(&pos).copied().unwrap_or(0)
            } else if let Some(&level) = self.analog_emission.get(&state) {
                level
            } else {
                15
            };
        }
        if !with_wires {
            return 0;
        }
        // Dust powers the block beneath it and the sides it connects to,
        // never the block above.
        if let Some((power, stored)) = self.wires.get(&state) {
            if *power > 0 {
                match toward {
                    Dir::Down => return *power,
                    Dir::Up => return 0,
                    side => {
                        if crate::wire::connects_toward(self, world, pos, *stored, side) {
                            return *power;
                        }
                    }
                }
            }
        }
        0
    }

    /// `Level.getDirectSignalTo`: the strongest *strong* signal into `pos`.
    ///
    /// Dust is the subtle one. `RedStoneWireBlock.getDirectSignal` delegates
    /// straight to `getSignal`, so dust strongly powers **everything it powers
    /// weakly** — the block below it *and* every side it connects into. A
    /// community door hangs on exactly that: dust running beside a solid block
    /// makes that block a source for anything touching it.
    fn direct_signal_to(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        with_wires: bool,
    ) -> u8 {
        let mut best = 0u8;
        if !self.power_info.is_empty() {
            let pinfo = self.power_info_slice();
            if let Some((base, row, layer)) = world.interior_neighbors_base(pos) {
                let states = world.raw_states();
                let steps: [(Dir, isize, Dir, u32); 6] = [
                    (Dir::Down, -layer, Dir::Up, 2),
                    (Dir::Up, layer, Dir::Down, 1),
                    (Dir::North, -row, Dir::South, 4),
                    (Dir::South, row, Dir::North, 3),
                    (Dir::West, -1, Dir::East, 6),
                    (Dir::East, 1, Dir::West, 5),
                ];
                let mask = if with_wires {
                    INFO_STRONG_POWERED | INFO_LIT_WIRE
                } else {
                    INFO_STRONG_POWERED
                };
                for &(dir, step, toward, tc) in &steps {
                    let state = states[base.wrapping_add_signed(step)];
                    let info = pinfo.get(state.raw() as usize).copied().unwrap_or(0);
                    if info & mask == 0 {
                        continue;
                    }
                    if (with_wires && (info & INFO_LIT_WIRE != 0))
                        || (((info >> SHIFT_STRONG_INTO) & 7) == tc)
                    {
                        let strong = self.emitted_info(
                            world,
                            outs,
                            pos.offset(dir),
                            info,
                            toward,
                            with_wires,
                        );
                        if strong > best {
                            best = strong;
                            if best == 15 {
                                break;
                            }
                        }
                    }
                }
                return best;
            }
            for (dir, state) in crate::pos::ALL_DIRS.into_iter().zip(world.neighbours(pos)) {
                if state == StateId::AIR {
                    continue;
                }
                let info = self.info(state);
                let toward = dir.opposite();
                if (with_wires && (info & INFO_WIRE != 0))
                    || (((info >> SHIFT_STRONG_INTO) & 7) == dir_code(toward))
                {
                    let strong =
                        self.emitted_info(world, outs, pos.offset(dir), info, toward, with_wires);
                    best = best.max(strong);
                    if best == 15 {
                        break;
                    }
                }
            }
            return best;
        }
        for (dir, state) in crate::pos::ALL_DIRS.into_iter().zip(world.neighbours(pos)) {
            if state == StateId::AIR {
                continue;
            }
            let toward = dir.opposite();
            if (with_wires && self.wires.contains_key(&state))
                || self.strong_into.get(&state) == Some(&toward)
            {
                let neighbour = pos.offset(dir);
                let strong = self.emitted_state(world, outs, neighbour, state, toward, with_wires);
                best = best.max(strong);
                if best == 15 {
                    break;
                }
            }
        }
        best
    }

    /// `signal_strength` with `shouldSignal` off — every wire contribution
    /// muted, including dust strongly powering the conductor it sits on. This
    /// is what the dust evaluator's `getBlockSignal` reads.
    #[inline]
    pub(super) fn signal_no_wire(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> u8 {
        let state = world.get(pos);
        if state == StateId::AIR {
            return 0;
        }
        if !self.power_info.is_empty() {
            let info = self.info(state);
            let mut strength = self.emitted_info(world, outs, pos, info, toward, false);
            if strength < 15 && (info & INFO_CONDUCTOR != 0) {
                strength = strength.max(self.direct_signal_to(world, outs, pos, false));
            }
            return strength;
        }
        let mut strength = self.emitted_state(world, outs, pos, state, toward, false);
        if strength < 15 && self.conductors.contains(&state) {
            strength = strength.max(self.direct_signal_to(world, outs, pos, false));
        }
        strength
    }

    pub(crate) fn block_signal_cursor(&self, world: &World, outs: &crate::behaviour::ComparatorOutputs, pos: Pos) -> Option<u8> {
        self.block_signal_cursor_masked(world, outs, pos, 0x3F)
    }

    pub(super) fn block_signal_cursor_masked(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        dir_mask: u8,
    ) -> Option<u8> {
        let reader = world.local_reader(pos)?;
        if !self.power_info.is_empty() {
            let pinfo = self.power_info_slice();
            let rules_ptr = pinfo.as_ptr() as usize;
            let base = reader.base;
            if let Some(cached) = world.memo_block_signal_get(rules_ptr, base) {
                return Some(cached);
            }
            if world.no_non_wire_power_near_interior(rules_ptr, pos) {
                return Some(0);
            }
            let (best, _) = self.block_signal_scan_interior(
                outs,
                pinfo,
                pos,
                reader.states,
                base,
                reader.row,
                reader.layer,
                dir_mask,
            );
            return Some(best);
        }
        let mut best = 0u8;
        for dir in crate::pos::ALL_DIRS {
            let (x, y, z) = dir.delta();
            let state = reader.get([x, y, z]);
            if state == StateId::AIR {
                continue;
            }
            let neighbour = pos.offset(dir);
            let mut signal = self.emitted_state(world, outs, neighbour, state, dir.opposite(), false);
            if signal < 15 && self.conductors.contains(&state) {
                for strong_dir in crate::pos::ALL_DIRS {
                    let (dx, dy, dz) = strong_dir.delta();
                    let source = reader.get([x + dx, y + dy, z + dz]);
                    if source == StateId::AIR {
                        continue;
                    }
                    let toward = strong_dir.opposite();
                    if self.strong_into.get(&source) == Some(&toward) {
                        signal = signal.max(self.emitted_state(world, outs,
                            neighbour.offset(strong_dir), source, toward, false));
                        if signal == 15 {
                            break;
                        }
                    }
                }
            }
            best = best.max(signal);
            if best == 15 { break; }
        }
        Some(best)
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn block_signal_scan_interior(
        &self,
        outs: &crate::behaviour::ComparatorOutputs,
        pinfo: &[u32],
        pos: Pos,
        states: &[StateId],
        base: usize,
        row: isize,
        layer: isize,
        dir_mask: u8,
    ) -> (u8, bool) {
        let mut best = 0u8;
        let mut saw_comparator = false;
        let steps: [(Dir, isize, u32); 6] = [
            (Dir::Down, -layer, 2),
            (Dir::Up, layer, 1),
            (Dir::North, -row, 4),
            (Dir::South, row, 3),
            (Dir::West, -1, 6),
            (Dir::East, 1, 5),
        ];
        let mut m = dir_mask & 0x3F;
        while m != 0 {
            let fi = m.trailing_zeros() as usize;
            m &= m - 1;
            let (dir, step, toward_code) = steps[fi];
            let n_idx = base.wrapping_add_signed(step);
            let state = states[n_idx];
            if state == StateId::AIR {
                continue;
            }
            let info = pinfo.get(state.raw() as usize).copied().unwrap_or(0);
            if info & (INFO_POWERED | INFO_CONDUCTOR) == 0 {
                continue;
            }
            let mut signal = if info & INFO_POWERED != 0 {
                let only = (info >> SHIFT_EMIT_ONLY) & 7;
                let except = (info >> SHIFT_EMIT_EXCEPT) & 7;
                if (only == 0 || only == toward_code) && (except == 0 || except != toward_code) {
                    if info & INFO_COMPARATOR != 0 {
                        saw_comparator = true;
                        outs.get(&pos.offset(dir)).copied().unwrap_or(0)
                    } else {
                        ((info >> SHIFT_LEVEL) & 15) as u8
                    }
                } else {
                    0
                }
            } else {
                0
            };
            if signal < 15 && (info & INFO_CONDUCTOR != 0) {
                // Straight-line 6-neighbor bitwise OR fast-exit: skips full check
                // whenever no strong-powered block touches this conductor.
                let s0 = pinfo
                    .get(states[n_idx.wrapping_add_signed(-layer)].raw() as usize)
                    .copied()
                    .unwrap_or(0);
                let s1 = pinfo
                    .get(states[n_idx.wrapping_add_signed(layer)].raw() as usize)
                    .copied()
                    .unwrap_or(0);
                let s2 = pinfo
                    .get(states[n_idx.wrapping_add_signed(-row)].raw() as usize)
                    .copied()
                    .unwrap_or(0);
                let s3 = pinfo
                    .get(states[n_idx.wrapping_add_signed(row)].raw() as usize)
                    .copied()
                    .unwrap_or(0);
                let s4 = pinfo
                    .get(states[n_idx.wrapping_add_signed(-1)].raw() as usize)
                    .copied()
                    .unwrap_or(0);
                let s5 = pinfo
                    .get(states[n_idx.wrapping_add_signed(1)].raw() as usize)
                    .copied()
                    .unwrap_or(0);
                if (s0 | s1 | s2 | s3 | s4 | s5) & INFO_STRONG_POWERED != 0 {
                    let sinfos = [s0, s1, s2, s3, s4, s5];
                    for (si, &(sdir, _, st_code)) in steps.iter().enumerate() {
                        let sinfo = sinfos[si];
                        if sinfo & INFO_STRONG_POWERED == 0 {
                            continue;
                        }
                        if ((sinfo >> SHIFT_STRONG_INTO) & 7) == st_code {
                            let only = (sinfo >> SHIFT_EMIT_ONLY) & 7;
                            let except = (sinfo >> SHIFT_EMIT_EXCEPT) & 7;
                            if (only == 0 || only == st_code) && (except == 0 || except != st_code)
                            {
                                let emitted = if sinfo & INFO_COMPARATOR != 0 {
                                    saw_comparator = true;
                                    outs.get(&pos.offset(dir).offset(sdir))
                                        .copied()
                                        .unwrap_or(0)
                                } else {
                                    ((sinfo >> SHIFT_LEVEL) & 15) as u8
                                };
                                if emitted > signal {
                                    signal = emitted;
                                    if signal == 15 {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if signal > best {
                best = signal;
                if best == 15 {
                    break;
                }
            }
        }
        (best, saw_comparator)
    }

    /// Compute `(incoming_signal, 12bit_wire_mask)` from `reader` in one pass.
    /// Bit `0..4`: `[North, South, West, East]`,
    /// Bit `4..8`: `[North+Up, South+Up, West+Up, East+Up]`,
    /// Bit `8..12`: `[North+Down, South+Down, West+Down, East+Down]`.
    #[inline(always)]
    fn incoming_signal_and_mask_from_reader(
        pinfo: &[u32],
        states: &[StateId],
        base: usize,
        row: isize,
        layer: isize,
    ) -> (u8, u16) {
        let up_state = states[base.wrapping_add_signed(layer)];
        let covered = up_state != StateId::AIR
            && (pinfo.get(up_state.raw() as usize).copied().unwrap_or(0) & INFO_CONDUCTOR != 0);
        let mut best = 0u8;
        let mut mask = 0u16;
        let hsteps = [-row, row, -1, 1];
        for (i, &step) in hsteps.iter().enumerate() {
            let side_idx = base.wrapping_add_signed(step);
            let side_state = states[side_idx];
            if side_state == StateId::AIR {
                let down_state = states[side_idx.wrapping_add_signed(-layer)];
                if down_state != StateId::AIR {
                    let dinfo = pinfo.get(down_state.raw() as usize).copied().unwrap_or(0);
                    if dinfo & INFO_WIRE != 0 {
                        mask |= 1u16 << (i + 8);
                        let lvl = ((dinfo >> SHIFT_LEVEL) & 15) as u8;
                        if lvl > best {
                            best = lvl;
                        }
                    }
                }
                continue;
            }
            let sinfo = pinfo.get(side_state.raw() as usize).copied().unwrap_or(0);
            if sinfo & INFO_WIRE != 0 {
                mask |= 1u16 << i;
                let lvl = ((sinfo >> SHIFT_LEVEL) & 15) as u8;
                if lvl > best {
                    best = lvl;
                }
            }
            if sinfo & INFO_CONDUCTOR != 0 {
                if !covered {
                    let up_diag = states[side_idx.wrapping_add_signed(layer)];
                    if up_diag != StateId::AIR {
                        let uinfo = pinfo.get(up_diag.raw() as usize).copied().unwrap_or(0);
                        if uinfo & INFO_WIRE != 0 {
                            mask |= 1u16 << (i + 4);
                            let lvl = ((uinfo >> SHIFT_LEVEL) & 15) as u8;
                            if lvl > best {
                                best = lvl;
                            }
                        }
                    }
                }
            } else {
                let down_diag = states[side_idx.wrapping_add_signed(-layer)];
                if down_diag != StateId::AIR {
                    let dinfo = pinfo.get(down_diag.raw() as usize).copied().unwrap_or(0);
                    if dinfo & INFO_WIRE != 0 {
                        mask |= 1u16 << (i + 8);
                        let lvl = ((dinfo >> SHIFT_LEVEL) & 15) as u8;
                        if lvl > best {
                            best = lvl;
                        }
                    }
                }
            }
        }
        (best.saturating_sub(1), mask)
    }

    #[inline(always)]
    fn incoming_signal_from_mask(
        pinfo: &[u32],
        states: &[StateId],
        base: usize,
        row: isize,
        layer: isize,
        mut mask: u16,
    ) -> u8 {
        if mask == 0 {
            return 0;
        }
        let mut best = 0u8;
        // Fast path for horizontal-only dust runs (~90% of wire cells): avoids
        // eagerly computing 8 unused vertical offsets and jump-table dispatch.
        if (mask & 0x0FF0) == 0 {
            #[inline(always)]
            fn check_lvl(pinfo: &[u32], states: &[StateId], idx: usize, best: &mut u8) -> bool {
                let st = states[idx];
                let lvl = ((pinfo[st.raw() as usize] >> SHIFT_LEVEL) & 15) as u8;
                if lvl > *best {
                    *best = lvl;
                    if lvl == 15 {
                        return true;
                    }
                }
                false
            }
            if (mask & 1) != 0 && check_lvl(pinfo, states, base.wrapping_add_signed(-row), &mut best) {
                return 14;
            }
            if (mask & 2) != 0 && check_lvl(pinfo, states, base.wrapping_add_signed(row), &mut best) {
                return 14;
            }
            if (mask & 4) != 0 && check_lvl(pinfo, states, base.wrapping_add_signed(-1), &mut best) {
                return 14;
            }
            if (mask & 8) != 0 && check_lvl(pinfo, states, base.wrapping_add_signed(1), &mut best) {
                return 14;
            }
            return best.saturating_sub(1);
        }
        while mask != 0 {
            let k = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let off = match k {
                0 => -row,
                1 => row,
                2 => -1,
                3 => 1,
                4 => -row + layer,
                5 => row + layer,
                6 => -1 + layer,
                7 => 1 + layer,
                8 => -row - layer,
                9 => row - layer,
                10 => -1 - layer,
                _ => 1 - layer,
            };
            let st = states[base.wrapping_add_signed(off)];
            let lvl = ((pinfo[st.raw() as usize] >> SHIFT_LEVEL) & 15) as u8;
            if lvl > best {
                best = lvl;
                if best == 15 {
                    return 14;
                }
            }
        }
        best.saturating_sub(1)
    }

    /// Fused interior vanilla wire target evaluation (`max(block_signal, incoming_signal)`)
    /// when `world_idx` is already known: checks the `non_wire_gen`-stamped L1
    /// `memo_wire_plan` BEFORE calling `local_reader(pos)`, avoiding coordinate
    /// math on ~85% of cascade hits. Also returns `has_shape_watcher` cached in
    /// bit 47 of the same slot so `set_wire_power_only_at` skips chunk/neighbor
    /// shape-watcher checks on 99%+ of wire writes.
    #[inline]
    pub(crate) fn wire_target_interior_at(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        behaviours: Option<&crate::behaviour::BehaviourTable>,
        pos: Pos,
        current: u8,
        world_idx: usize,
    ) -> Option<(u8, usize, isize, isize, bool)> {
        if self.power_info.is_empty() {
            return None;
        }
        let pinfo = self.power_info_slice();
        let rules_ptr = pinfo.as_ptr() as usize;
        if world_idx != usize::MAX {
            if let Some((blk, wire_mask, has_watcher)) =
                world.memo_wire_plan_get(rules_ptr, world_idx)
            {
                let row = world.size_x() as isize;
                let layer = world.layer_stride() as isize;
                if blk == 15 || wire_mask == 0 {
                    return Some((blk, world_idx, row, layer, has_watcher));
                }
                let inc = Self::incoming_signal_from_mask(
                    pinfo,
                    world.raw_states(),
                    world_idx,
                    row,
                    layer,
                    wire_mask,
                );
                return Some((blk.max(inc), world_idx, row, layer, has_watcher));
            }
        }
        self.wire_target_interior_miss(world, outs, behaviours, pos, current)
    }

    /// Outlined cache-miss path for `wire_target_interior_at` to keep the hot
    /// vanilla wire callback tiny in I-cache.
    #[inline(never)]
    fn wire_target_interior_miss(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        behaviours: Option<&crate::behaviour::BehaviourTable>,
        pos: Pos,
        current: u8,
    ) -> Option<(u8, usize, isize, isize, bool)> {
        self.wire_target_interior(world, outs, behaviours, pos, current)
    }

    /// Compute whether any of the 6 orthogonal neighbors of interior `base`
    /// watches wire power shape updates. Whoever writes the power also has to ask
    /// [`crate::wire::turns_dust_vanilla`], which costs too much to ask before.
    #[inline]
    fn compute_wire_shape_watcher(
        &self,
        world: &World,
        behaviours: Option<&crate::behaviour::BehaviourTable>,
        pos: Pos,
        base: usize,
        row: isize,
        layer: isize,
    ) -> bool {
        let Some(table) = behaviours else {
            return true;
        };
        if !table.has_custom
            && (world.orth_listener_bits_interior(table.chunk_meta_version(), pos)
                & crate::behaviour::CHUNK_HAS_WIRE_SHAPE_WATCHER)
                == 0
        {
            return false;
        }
        let states = world.raw_states();
        let flags_slice = table.flags_slice();
        let steps = [-1, 1, -row, row, -layer, layer];
        steps.into_iter().any(|step| {
            let s = states[base.wrapping_add_signed(step)];
            s != StateId::AIR
                && (flags_slice.get(s.raw() as usize).copied().unwrap_or(0)
                    & crate::behaviour::FLAG_SHAPE_WATCHES_WIRE_POWER
                    != 0)
        })
    }

    /// Fused interior vanilla wire target evaluation (`max(block_signal, incoming_signal)`)
    /// sharing a single `local_reader(pos)`, `non_wire_gen`-stamped L1 `(block_signal, wire_mask)`
    /// cache, and split non-wire/lit-wire chunk counts.
    #[inline]
    pub(crate) fn wire_target_interior(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        behaviours: Option<&crate::behaviour::BehaviourTable>,
        pos: Pos,
        current: u8,
    ) -> Option<(u8, usize, isize, isize, bool)> {
        if self.power_info.is_empty() {
            return None;
        }
        let reader = world.local_reader(pos)?;
        let pinfo = self.power_info_slice();
        let rules_ptr = pinfo.as_ptr() as usize;
        let base = reader.base;
        let row = reader.row;
        let layer = reader.layer;
        if let Some((blk, wire_mask, has_watcher)) = world.memo_wire_plan_get(rules_ptr, base) {
            if blk == 15 || wire_mask == 0 {
                return Some((blk, base, row, layer, has_watcher));
            }
            let inc =
                Self::incoming_signal_from_mask(pinfo, reader.states, base, row, layer, wire_mask);
            return Some((blk.max(inc), base, row, layer, has_watcher));
        }
        let (has_non_wire, has_lit_wire) = if current == 0 {
            world.power_presence_near_interior(rules_ptr, pos)
        } else {
            // `current > 0` guarantees this wire itself is lit in its 4x4x4 chunk.
            (!world.no_non_wire_power_near_interior(rules_ptr, pos), true)
        };
        let (blk, saw_comparator) = if !has_non_wire {
            (0u8, false)
        } else {
            self.block_signal_scan_interior(
                outs,
                pinfo,
                pos,
                reader.states,
                base,
                row,
                layer,
                0x3F,
            )
        };
        if blk == 15 {
            let has_watcher =
                self.compute_wire_shape_watcher(world, behaviours, pos, base, row, layer);
            if !saw_comparator {
                world.memo_wire_plan_put(rules_ptr, base, 15, 0, has_watcher);
            }
            return Some((15, base, row, layer, has_watcher));
        }
        if !has_lit_wire && blk == 0 {
            // Completely dark neighborhood; avoid scanning 9 neighbors just to build
            // wire_mask for a cell that may never light up.
            return Some((0, base, row, layer, true));
        }
        let (inc, wire_mask) =
            Self::incoming_signal_and_mask_from_reader(pinfo, reader.states, base, row, layer);
        let has_watcher = if !saw_comparator && blk <= 15 {
            let hw = self.compute_wire_shape_watcher(
                world,
                behaviours,
                pos,
                base,
                row,
                layer,
            );
            world.memo_wire_plan_put(rules_ptr, base, blk, wire_mask, hw);
            hw
        } else {
            true
        };
        Some((blk.max(inc), base, row, layer, has_watcher))
    }

    /// Look up the wire state matching `state`'s connection shape with `power`
    /// without re-reading the world.
    #[inline(always)]
    pub(crate) fn wire_with_power_state(&self, state: StateId, power: u8) -> Option<StateId> {
        if power > 15 || self.wire_shape_code.is_empty() {
            return None;
        }
        let code = *self.wire_shape_code.get(state.raw() as usize)?;
        if code < 81 {
            self.wire_shapes
                .get(usize::from(power) * 81 + usize::from(code))
                .copied()
                .flatten()
        } else {
            None
        }
    }

    /// Why `pos` does or does not power `toward` — a diagnostic for tracing a
    /// dust level back to its source.
    pub fn explain_power(&self, world: &World, pos: Pos, toward: Dir) -> String {
        let outs = crate::behaviour::ComparatorOutputs::default();
        let state = world.get(pos);
        format!(
            "emitted={} direct_to={} conductor={} => {}",
            self.emitted(world, &outs, pos, toward, true),
            self.direct_signal_to(world, &outs, pos, true),
            self.conductors.contains(&state),
            self.signal_strength(world, &outs, pos, toward)
        )
    }

    /// A power-source tree for `pos` — who powers this cell and why — as JSON.
    ///
    /// Every debugging session over a broken redstone build reconstructs this
    /// by hand, one probe at a time; the engine already knows, so it says.
    /// Each node reports the cell's state, what it carries or emits, and the
    /// inputs that feed it, decomposed the way vanilla computes them:
    ///
    /// - a **wire** splits into per-neighbour `block_signal` (the non-wire
    ///   signal each side pushes in) and `wire`/`wire_up`/`wire_down` steps
    ///   (adjacent and diagonal dust, one level down each);
    /// - a **conductor** lists the `strong` signals into it — what it
    ///   re-emits on every face;
    /// - anything else lists `signal` per side — `Level.getSignal` from each
    ///   neighbour, the read a torch base, repeater rear or comparator side
    ///   actually makes.
    ///
    /// Inputs recurse toward their sources. A cycle (a repeater ring holding
    /// a phantom carry) stops with `"cycle": true`; depth caps with
    /// `"truncated": true` so a long dust run stays readable. `outs` carries
    /// the comparator block-entity strengths ([`crate::Simulation::comparator_outputs`]);
    /// pass an empty map only if the build has no comparators.
    pub fn conduction_trace(
        &self,
        registry: &StateRegistry,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
    ) -> String {
        let mut out = String::new();
        let mut path = Vec::new();
        self.trace_node(registry, world, outs, pos, &mut path, &mut out);
        out
    }

    fn trace_node(
        &self,
        registry: &StateRegistry,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        path: &mut Vec<Pos>,
        out: &mut String,
    ) {
        use std::fmt::Write as _;
        /// Deep enough for a full 15-cell dust run with sources behind it,
        /// shallow enough that the tree stays a diagnostic and not a dump.
        const MAX_DEPTH: usize = 24;
        let state = world.get(pos);
        let descriptor = registry.descriptor(state).unwrap_or("minecraft:air");
        let _ = write!(
            out,
            "{{\"pos\":[{},{},{}],\"state\":\"{descriptor}\"",
            pos.x, pos.y, pos.z
        );
        if path.contains(&pos) {
            out.push_str(",\"cycle\":true}");
            return;
        }
        if path.len() >= MAX_DEPTH {
            out.push_str(",\"truncated\":true}");
            return;
        }

        struct Input {
            mechanism: &'static str,
            dir: &'static str,
            from: Pos,
            power: u8,
        }
        let wire_power_at = |p: Pos| self.wires.get(&world.get(p)).map(|(power, _)| *power);
        let conductor_at = |p: Pos| self.conductors.contains(&world.get(p));
        let mut inputs: Vec<Input> = Vec::new();
        let kind;
        let power;
        if let Some((wire_power, _)) = self.wires.get(&state).copied() {
            kind = "wire";
            power = wire_power;
            // `getBlockSignal`, decomposed per neighbour: the strongest
            // non-wire signal each side pushes into the dust.
            for dir in crate::pos::ALL_DIRS {
                let n = pos.offset(dir);
                let signal = self.signal_no_wire(world, outs, n, dir.opposite());
                if signal > 0 {
                    inputs.push(Input {
                        mechanism: "block_signal",
                        dir: dir_name(dir),
                        from: n,
                        power: signal,
                    });
                }
            }
            // `getIncomingWireSignal`, decomposed: adjacent dust and the
            // up/down diagonals, each one level down. The up-diagonal is cut
            // by a conductor over this dust, exactly as in vanilla.
            let covered = conductor_at(pos.offset(Dir::Up));
            for dir in [Dir::North, Dir::South, Dir::West, Dir::East] {
                let side = pos.offset(dir);
                if let Some(p) = wire_power_at(side) {
                    if p > 1 {
                        inputs.push(Input {
                            mechanism: "wire",
                            dir: dir_name(dir),
                            from: side,
                            power: p - 1,
                        });
                    }
                }
                if conductor_at(side) {
                    if !covered {
                        if let Some(p) = wire_power_at(side.offset(Dir::Up)) {
                            if p > 1 {
                                inputs.push(Input {
                                    mechanism: "wire_up",
                                    dir: dir_name(dir),
                                    from: side.offset(Dir::Up),
                                    power: p - 1,
                                });
                            }
                        }
                    }
                } else if let Some(p) = wire_power_at(side.offset(Dir::Down)) {
                    if p > 1 {
                        inputs.push(Input {
                            mechanism: "wire_down",
                            dir: dir_name(dir),
                            from: side.offset(Dir::Down),
                            power: p - 1,
                        });
                    }
                }
            }
        } else if self.conductors.contains(&state) {
            kind = "conductor";
            // What the conductor re-emits: the strongest strong signal into it.
            power = self.direct_signal_to(world, outs, pos, true);
            for dir in crate::pos::ALL_DIRS {
                let n = pos.offset(dir);
                let toward = dir.opposite();
                let n_state = world.get(n);
                // Mirrors `direct_signal_to`: dust strongly powers everything
                // it powers weakly, components only out of `strong_into`.
                let strong = if self.wires.contains_key(&n_state)
                    || self.strong_into.get(&n_state) == Some(&toward)
                {
                    self.emitted(world, outs, n, toward, true)
                } else {
                    0
                };
                if strong > 0 {
                    inputs.push(Input {
                        mechanism: "strong",
                        dir: dir_name(dir),
                        from: n,
                        power: strong,
                    });
                }
            }
        } else {
            kind = if self.signal_sources.contains(&state) {
                "source"
            } else {
                "block"
            };
            let mut best = 0u8;
            for dir in crate::pos::ALL_DIRS {
                best = best.max(self.emitted(world, outs, pos, dir, true));
            }
            power = best;
            for dir in crate::pos::ALL_DIRS {
                let n = pos.offset(dir);
                let signal = self.signal_strength(world, outs, n, dir.opposite());
                if signal > 0 {
                    inputs.push(Input {
                        mechanism: "signal",
                        dir: dir_name(dir),
                        from: n,
                        power: signal,
                    });
                }
            }
        }
        let _ = write!(out, ",\"kind\":\"{kind}\",\"power\":{power},\"inputs\":[");
        path.push(pos);
        for (i, input) in inputs.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"mechanism\":\"{}\",\"dir\":\"{}\",\"power\":{},\"source\":",
                input.mechanism, input.dir, input.power
            );
            self.trace_node(registry, world, outs, input.from, path, out);
            out.push('}');
        }
        path.pop();
        out.push_str("]}");
    }
}

/// The lowercase name vanilla uses for a direction, for JSON.
fn dir_name(dir: Dir) -> &'static str {
    match dir {
        Dir::Down => "down",
        Dir::Up => "up",
        Dir::North => "north",
        Dir::South => "south",
        Dir::West => "west",
        Dir::East => "east",
    }
}

impl crate::wire::WireWorld for VanillaRules {
    fn hash_origin(&self) -> Pos {
        self.hash_origin
    }

    /// `getBlockSignal`: the strongest non-wire signal into the wire.
    ///
    /// Comparator strengths, strongly powered conductors and one-directional
    /// diodes all fall out of the shared power model — the wire path used to
    /// special-case comparators and answer a flat 15 for everything else,
    /// which lit a whole door's dust from a comparator that was emitting 0.
    fn block_signal(&self, ctx: &crate::behaviour::TickCtx<'_>, pos: Pos) -> u8 {
        if let Some(signal) = self.block_signal_cursor(ctx.world, ctx.comparator_out, pos) {
            return signal;
        }
        let mut best = 0u8;
        for dir in crate::pos::ALL_DIRS {
            best = best.max(self.signal_no_wire(
                ctx.world,
                ctx.comparator_out,
                pos.offset(dir),
                dir.opposite(),
            ));
            if best == 15 {
                break;
            }
        }
        best
    }

    fn conductor(&self, world: &World, pos: Pos) -> bool {
        // isRedstoneConductor: the diagonal rules run on conductivity, which
        // is what makes glass a diode — full-cube-ness is not enough.
        self.conductors.contains(&world.get(pos))
    }

    fn wire_power(&self, world: &World, pos: Pos) -> Option<u8> {
        self.wires.get(&world.get(pos)).map(|(power, _)| *power)
    }

    #[inline]
    fn wire_with_power(&self, world: &World, pos: Pos, power: u8) -> Option<StateId> {
        if power > 15 { return None; }
        let state = world.get(pos);
        if !self.wire_shape_code.is_empty() {
            let code = *self.wire_shape_code.get(state.raw() as usize)?;
            if code < 81 {
                return self.wire_shapes.get(usize::from(power) * 81 + usize::from(code)).copied().flatten();
            }
            return None;
        }
        let (_, sides) = self.wires.get(&state)?;
        self.wire_with_shape(power, *sides)
    }

    fn wire_shape(&self, world: &World, pos: Pos) -> Option<(u8, [crate::wire::WireSide; 4])> {
        self.wires.get(&world.get(pos)).copied()
    }

    fn turns_dust(&self, world: &World, pos: Pos) -> bool {
        self.has_power_info() && crate::wire::turns_dust_vanilla(self, world, pos)
    }

    fn wire_with_shape(&self, power: u8, sides: [crate::wire::WireSide; 4]) -> Option<StateId> {
        self.wire_shapes.get(wire_shape_index(power, sides)).copied().flatten()
    }

    fn should_connect_to(&self, world: &World, pos: Pos, from: Option<Dir>) -> bool {
        let state = world.get(pos);
        match from {
            Some(dir) => self.wire_connects(state, dir),
            None => self.wires.contains_key(&state),
        }
    }

    fn wire_floor(&self, ctx: &crate::TickCtx<'_>, pos: Pos) -> bool {
        let state = ctx.world.get(pos);
        self.wire_floors.contains(&state)
            || (self.moving_pistons.contains(&state) && self.carried_floor(ctx, pos))
            || ctx
                .world
                .floating_dust
                .as_ref()
                .is_some_and(|floating| floating.contains(&pos.offset(Dir::Up)))
    }

    fn wire_side_sturdy(&self, world: &World, pos: Pos, face: Dir) -> bool {
        self.sturdy_face(world.get(pos), face)
    }

    fn sturdy_up(&self, world: &World, pos: Pos) -> bool {
        let state = world.get(pos);
        if !self.power_info.is_empty() {
            return self.info(state) & INFO_STURDY_UP != 0;
        }
        self.sturdy_up.contains(&state)
    }

    fn full_block(&self, world: &World, pos: Pos) -> bool {
        let state = world.get(pos);
        if !self.power_info.is_empty() {
            return self.info(state) & INFO_FULL_CUBE != 0;
        }
        self.full_cubes.contains(&state)
    }

    fn incoming_signal(&self, world: &World, pos: Pos) -> u8 {
        let mut best = 0u8;
        if !self.power_info.is_empty() {
            let pinfo = self.power_info_slice();
            if let Some(reader) = world.local_reader(pos) {
                if world.no_power_near_interior(pinfo.as_ptr() as usize, pos, 2) {
                    return 0;
                }
                let states = reader.states;
                let base = reader.base;
                let row = reader.row;
                let layer = reader.layer;
                let covered = pinfo
                    .get(states[base.wrapping_add_signed(layer)].raw() as usize)
                    .copied()
                    .unwrap_or(0)
                    & INFO_CONDUCTOR
                    != 0;
                for step in [-row, row, -1, 1] {
                    let side_idx = base.wrapping_add_signed(step);
                    let sinfo = pinfo
                        .get(states[side_idx].raw() as usize)
                        .copied()
                        .unwrap_or(0);
                    if sinfo & INFO_LIT_WIRE != 0 {
                        let lvl = ((sinfo >> SHIFT_LEVEL) & 15) as u8;
                        if lvl > best {
                            best = lvl;
                        }
                    }
                    if sinfo & INFO_CONDUCTOR != 0 {
                        if !covered {
                            let uinfo = pinfo
                                .get(states[side_idx.wrapping_add_signed(layer)].raw() as usize)
                                .copied()
                                .unwrap_or(0);
                            if uinfo & INFO_LIT_WIRE != 0 {
                                let lvl = ((uinfo >> SHIFT_LEVEL) & 15) as u8;
                                if lvl > best {
                                    best = lvl;
                                }
                            }
                        }
                    } else {
                        let dinfo = pinfo
                            .get(states[side_idx.wrapping_add_signed(-layer)].raw() as usize)
                            .copied()
                            .unwrap_or(0);
                        if dinfo & INFO_LIT_WIRE != 0 {
                            let lvl = ((dinfo >> SHIFT_LEVEL) & 15) as u8;
                            if lvl > best {
                                best = lvl;
                            }
                        }
                    }
                }
                return best.saturating_sub(1);
            }
            let covered = self.info(world.get(pos.offset(Dir::Up))) & INFO_CONDUCTOR != 0;
            for dir in [Dir::North, Dir::South, Dir::West, Dir::East] {
                let side = pos.offset(dir);
                let sinfo = self.info(world.get(side));
                if sinfo & INFO_WIRE != 0 {
                    best = best.max(((sinfo >> SHIFT_LEVEL) & 15) as u8);
                }
                if sinfo & INFO_CONDUCTOR != 0 {
                    if !covered {
                        let uinfo = self.info(world.get(side.offset(Dir::Up)));
                        if uinfo & INFO_WIRE != 0 {
                            best = best.max(((uinfo >> SHIFT_LEVEL) & 15) as u8);
                        }
                    }
                } else {
                    let dinfo = self.info(world.get(side.offset(Dir::Down)));
                    if dinfo & INFO_WIRE != 0 {
                        best = best.max(((dinfo >> SHIFT_LEVEL) & 15) as u8);
                    }
                }
            }
            return best.saturating_sub(1);
        }
        let covered = self.conductors.contains(&world.get(pos.offset(Dir::Up)));
        for dir in [Dir::North, Dir::South, Dir::West, Dir::East] {
            let side = pos.offset(dir);
            let side_state = world.get(side);
            if let Some((power, _)) = self.wires.get(&side_state) {
                best = best.max(*power);
            }
            if self.conductors.contains(&side_state) {
                if !covered {
                    if let Some((power, _)) = self.wires.get(&world.get(side.offset(Dir::Up))) {
                        best = best.max(*power);
                    }
                }
            } else if let Some((power, _)) = self.wires.get(&world.get(side.offset(Dir::Down))) {
                best = best.max(*power);
            }
        }
        best.saturating_sub(1)
    }
}

impl crate::wire::WireWorld for Arc<VanillaRules> {
    #[cfg(feature = "live-wire-plans")]
    #[inline]
    fn live_target(&self, world: &mut World, outputs: &crate::behaviour::ComparatorOutputs, pos: Pos) -> Option<u8> {
        let (wire_best, mask, base) = world.live_inputs_with_base(pos, &self.power_info)?;
        if mask == 0 || wire_best == 15 {
            return Some(wire_best);
        }
        let rules_ptr = self.power_info.as_ptr() as usize;
        if let Some(cached) = world.memo_block_signal_get(rules_ptr, base) {
            return Some(wire_best.max(cached));
        }
        let blk = self.block_signal_cursor_masked(world, outputs, pos, mask)?;
        Some(wire_best.max(blk))
    }

    fn hash_origin(&self) -> Pos {
        <VanillaRules as crate::wire::WireWorld>::hash_origin(self.as_ref())
    }

    fn block_signal(&self, ctx: &crate::behaviour::TickCtx<'_>, pos: Pos) -> u8 {
        <VanillaRules as crate::wire::WireWorld>::block_signal(self.as_ref(), ctx, pos)
    }

    fn conductor(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as crate::wire::WireWorld>::conductor(self.as_ref(), world, pos)
    }

    fn wire_power(&self, world: &World, pos: Pos) -> Option<u8> {
        <VanillaRules as crate::wire::WireWorld>::wire_power(self.as_ref(), world, pos)
    }

    fn wire_with_power(&self, world: &World, pos: Pos, power: u8) -> Option<StateId> {
        <VanillaRules as crate::wire::WireWorld>::wire_with_power(self.as_ref(), world, pos, power)
    }

    fn wire_shape(&self, world: &World, pos: Pos) -> Option<(u8, [crate::wire::WireSide; 4])> {
        <VanillaRules as crate::wire::WireWorld>::wire_shape(self.as_ref(), world, pos)
    }

    fn turns_dust(&self, world: &World, pos: Pos) -> bool {
        self.as_ref().turns_dust(world, pos)
    }

    fn wire_with_shape(&self, power: u8, sides: [crate::wire::WireSide; 4]) -> Option<StateId> {
        <VanillaRules as crate::wire::WireWorld>::wire_with_shape(self.as_ref(), power, sides)
    }

    fn should_connect_to(&self, world: &World, pos: Pos, from: Option<Dir>) -> bool {
        <VanillaRules as crate::wire::WireWorld>::should_connect_to(self.as_ref(), world, pos, from)
    }

    fn wire_floor(&self, ctx: &crate::TickCtx<'_>, pos: Pos) -> bool {
        self.as_ref().wire_floor(ctx, pos)
    }

    fn wire_side_sturdy(&self, world: &World, pos: Pos, face: Dir) -> bool {
        self.sturdy_face(world.get(pos), face)
    }

    fn sturdy_up(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as crate::wire::WireWorld>::sturdy_up(self.as_ref(), world, pos)
    }

    fn full_block(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as crate::wire::WireWorld>::full_block(self.as_ref(), world, pos)
    }

    fn incoming_signal(&self, world: &World, pos: Pos) -> u8 {
        <VanillaRules as crate::wire::WireWorld>::incoming_signal(self.as_ref(), world, pos)
    }
}

impl crate::fluid::FluidWorld for VanillaRules {
    fn water(&self, world: &World, pos: Pos) -> Option<crate::fluid::WaterKind> {
        self.waters.get(&world.get(pos)).copied()
    }

    fn can_flow_into(&self, world: &World, pos: Pos) -> bool {
        self.can_flow_into_state(world, pos, world.get(pos))
    }

    fn is_solid(&self, world: &World, pos: Pos) -> bool {
        self.full_cubes.contains(&world.get(pos))
    }

    fn is_fluid_floor(&self, world: &World, pos: Pos) -> bool {
        self.fluid_floors.contains(&world.get(pos))
    }

    #[inline]
    fn waterlogged_counterpart(&self, world: &World, pos: Pos) -> Option<StateId> {
        let state = world.get(pos);
        if state == StateId::AIR {
            return None;
        }
        if !self.waterlog_wet_table.is_empty() {
            let wet = self
                .waterlog_wet_table
                .get(state.raw() as usize)
                .copied()
                .unwrap_or(StateId::AIR);
            return (wet != StateId::AIR).then_some(wet);
        }
        self.waterlog_wet.get(&state).copied()
    }

    #[inline]
    fn water_state(&self, level: u8) -> Option<StateId> {
        self.water_levels.get(usize::from(level)).copied().flatten()
    }

    #[inline]
    fn water_of_state(&self, _world: &World, _pos: Pos, state: StateId) -> Option<crate::fluid::WaterKind> {
        self.waters.get(&state).copied()
    }

    #[inline]
    fn is_solid_state(&self, _world: &World, _pos: Pos, state: StateId) -> bool {
        self.full_cubes.contains(&state)
    }

    #[inline]
    fn can_flow_into_state(&self, _world: &World, _pos: Pos, state: StateId) -> bool {
        state == StateId::AIR || self.washable.contains(&state)
    }

    #[inline]
    fn fluid_info_table(&self) -> Option<&[u8]> {
        (!self.fluid_info.is_empty()).then_some(self.fluid_info.as_slice())
    }

    #[inline]
    fn bubble_state(&self, drag: bool) -> Option<StateId> {
        self.bubble_states[usize::from(drag)]
    }

    #[inline]
    fn bubble_source_drag(&self, state: StateId) -> Option<bool> {
        if self.soul_sand_state == Some(state) {
            Some(false)
        } else if self.magma_state == Some(state) {
            Some(true)
        } else {
            None
        }
    }

    #[inline]
    fn bubble_column_drag(&self, state: StateId) -> Option<bool> {
        if self.bubble_states[0] == Some(state) {
            Some(false)
        } else if self.bubble_states[1] == Some(state) {
            Some(true)
        } else {
            None
        }
    }

    #[inline]
    fn is_plain_water_source(&self, state: StateId) -> bool {
        self.water_levels[0] == Some(state)
    }

    #[inline]
    fn can_pass_wall(&self, world: &World, from: Pos, to: Pos, dir: Dir) -> bool {
        if !self.has_partial_fluid_walls {
            return true;
        }
        let fb = self
            .fluid_blocked_faces
            .get(world.get(from).raw() as usize)
            .copied()
            .unwrap_or(0);
        if fb & (1 << (dir as u8)) != 0 {
            return false;
        }
        let tb = self
            .fluid_blocked_faces
            .get(world.get(to).raw() as usize)
            .copied()
            .unwrap_or(0);
        tb & (1 << (dir.opposite() as u8)) == 0
    }

    #[inline]
    fn has_partial_fluid_walls(&self) -> bool {
        self.has_partial_fluid_walls
    }

    #[inline]
    fn lava(&self, world: &World, pos: Pos) -> Option<crate::fluid::WaterKind> {
        self.lavas.get(&world.get(pos)).copied()
    }

    #[inline]
    fn lava_state(&self, level: u8) -> Option<StateId> {
        self.lava_levels.get(usize::from(level)).copied().flatten()
    }

    #[inline]
    fn cobblestone_state(&self) -> Option<StateId> {
        self.cobblestone_state
    }

    #[inline]
    fn obsidian_state(&self) -> Option<StateId> {
        self.obsidian_state
    }

    #[inline]
    fn stone_state(&self) -> Option<StateId> {
        self.stone_state
    }

    #[inline]
    fn basalt_state(&self) -> Option<StateId> {
        self.basalt_state
    }

    #[inline]
    fn is_soul_soil(&self, state: StateId) -> bool {
        self.soul_soil_state == Some(state)
    }

    #[inline]
    fn is_blue_ice(&self, state: StateId) -> bool {
        self.blue_ice_state == Some(state)
    }

    #[inline]
    fn is_plain_water(&self, state: StateId) -> bool {
        self.water_levels[..=8].contains(&Some(state))
    }
}

impl crate::fluid::FluidWorld for Arc<VanillaRules> {
    #[inline]
    fn water(&self, world: &World, pos: Pos) -> Option<crate::fluid::WaterKind> {
        <VanillaRules as crate::fluid::FluidWorld>::water(self.as_ref(), world, pos)
    }

    #[inline]
    fn can_flow_into(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as crate::fluid::FluidWorld>::can_flow_into(self.as_ref(), world, pos)
    }

    #[inline]
    fn is_solid(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as crate::fluid::FluidWorld>::is_solid(self.as_ref(), world, pos)
    }

    #[inline]
    fn is_fluid_floor(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as crate::fluid::FluidWorld>::is_fluid_floor(self.as_ref(), world, pos)
    }

    #[inline]
    fn waterlogged_counterpart(&self, world: &World, pos: Pos) -> Option<StateId> {
        <VanillaRules as crate::fluid::FluidWorld>::waterlogged_counterpart(self.as_ref(), world, pos)
    }

    #[inline]
    fn water_state(&self, level: u8) -> Option<StateId> {
        <VanillaRules as crate::fluid::FluidWorld>::water_state(self.as_ref(), level)
    }

    #[inline]
    fn water_of_state(&self, world: &World, pos: Pos, state: StateId) -> Option<crate::fluid::WaterKind> {
        <VanillaRules as crate::fluid::FluidWorld>::water_of_state(self.as_ref(), world, pos, state)
    }

    #[inline]
    fn is_solid_state(&self, world: &World, pos: Pos, state: StateId) -> bool {
        <VanillaRules as crate::fluid::FluidWorld>::is_solid_state(self.as_ref(), world, pos, state)
    }

    #[inline]
    fn can_flow_into_state(&self, world: &World, pos: Pos, state: StateId) -> bool {
        <VanillaRules as crate::fluid::FluidWorld>::can_flow_into_state(self.as_ref(), world, pos, state)
    }

    #[inline]
    fn fluid_info_table(&self) -> Option<&[u8]> {
        <VanillaRules as crate::fluid::FluidWorld>::fluid_info_table(self.as_ref())
    }

    #[inline]
    fn bubble_state(&self, drag: bool) -> Option<StateId> {
        <VanillaRules as crate::fluid::FluidWorld>::bubble_state(self.as_ref(), drag)
    }

    #[inline]
    fn bubble_source_drag(&self, state: StateId) -> Option<bool> {
        <VanillaRules as crate::fluid::FluidWorld>::bubble_source_drag(self.as_ref(), state)
    }

    #[inline]
    fn bubble_column_drag(&self, state: StateId) -> Option<bool> {
        <VanillaRules as crate::fluid::FluidWorld>::bubble_column_drag(self.as_ref(), state)
    }

    #[inline]
    fn is_plain_water_source(&self, state: StateId) -> bool {
        <VanillaRules as crate::fluid::FluidWorld>::is_plain_water_source(self.as_ref(), state)
    }

    #[inline]
    fn can_pass_wall(&self, world: &World, from: Pos, to: Pos, dir: Dir) -> bool {
        <VanillaRules as crate::fluid::FluidWorld>::can_pass_wall(self.as_ref(), world, from, to, dir)
    }

    #[inline]
    fn has_partial_fluid_walls(&self) -> bool {
        <VanillaRules as crate::fluid::FluidWorld>::has_partial_fluid_walls(self.as_ref())
    }

    #[inline]
    fn lava(&self, world: &World, pos: Pos) -> Option<crate::fluid::WaterKind> {
        <VanillaRules as crate::fluid::FluidWorld>::lava(self.as_ref(), world, pos)
    }

    #[inline]
    fn lava_state(&self, level: u8) -> Option<StateId> {
        <VanillaRules as crate::fluid::FluidWorld>::lava_state(self.as_ref(), level)
    }

    #[inline]
    fn cobblestone_state(&self) -> Option<StateId> {
        <VanillaRules as crate::fluid::FluidWorld>::cobblestone_state(self.as_ref())
    }

    #[inline]
    fn obsidian_state(&self) -> Option<StateId> {
        <VanillaRules as crate::fluid::FluidWorld>::obsidian_state(self.as_ref())
    }

    #[inline]
    fn stone_state(&self) -> Option<StateId> {
        <VanillaRules as crate::fluid::FluidWorld>::stone_state(self.as_ref())
    }

    #[inline]
    fn basalt_state(&self) -> Option<StateId> {
        <VanillaRules as crate::fluid::FluidWorld>::basalt_state(self.as_ref())
    }

    #[inline]
    fn is_soul_soil(&self, state: StateId) -> bool {
        <VanillaRules as crate::fluid::FluidWorld>::is_soul_soil(self.as_ref(), state)
    }

    #[inline]
    fn is_blue_ice(&self, state: StateId) -> bool {
        <VanillaRules as crate::fluid::FluidWorld>::is_blue_ice(self.as_ref(), state)
    }

    #[inline]
    fn is_plain_water(&self, state: StateId) -> bool {
        <VanillaRules as crate::fluid::FluidWorld>::is_plain_water(self.as_ref(), state)
    }
}

impl crate::scaffolding::ScaffoldingWorld for Arc<VanillaRules> {
    fn scaffold_distance(&self, world: &World, pos: Pos) -> Option<u8> {
        self.scaffold_distances.get(&world.get(pos)).copied()
    }
    fn scaffold_support(&self, ctx: &crate::TickCtx<'_>, pos: Pos) -> bool {
        let state = ctx.world.get(pos);
        if !self.moving_pistons.contains(&state) {
            return self.scaffold_supports.contains(&state);
        }
        self.carried_floor(ctx, pos)
    }
}

impl VanillaRules {
    /// Whether vibrations stop at `state` (`occludes_vibration_signals`).
    pub(crate) fn muffles(&self, state: StateId) -> bool {
        self.muffling.contains(&state)
    }

    /// Whether `state` is in the `vibration_resonators` tag.
    pub(crate) fn resonates(&self, state: StateId) -> bool {
        self.resonators.contains(&state)
    }

    /// Every dust in `world` that has no floor.
    pub(crate) fn floating_dust(
        &self,
        world: &World,
    ) -> std::collections::HashSet<Pos, crate::pos::PosBuildHasher> {
        if self.wire_shapes.is_empty() {
            return Default::default();
        }
        world
            .iter_non_air()
            .filter(|(pos, state)| {
                let floor = world.get(pos.offset(Dir::Down));
                self.wires.contains_key(state)
                    && !self.wire_floors.contains(&floor)
                    && !self.moving_pistons.contains(&floor)
            })
            .map(|(pos, _)| pos)
            .collect()
    }

    /// Whether a block in flight through `pos` has a whole top face there now.
    fn carried_floor(&self, ctx: &crate::TickCtx<'_>, pos: Pos) -> bool {
        let Some(movement) = ctx.moves.iter().find(|m| m.resolve_on != u64::MAX && m.pos == pos) else { return false; };
        let Some(sweep) = movement.sweep else { return false; };
        let progress = (1.0 - movement.resolve_on.saturating_sub(ctx.tick) as f64 * 0.5).max(0.0);
        if movement.source_piston {
            let mut boxes: Vec<_> = crate::piston::shove_shape_boxes(Pos::new(0, 0, 0), sweep, progress, true)
                .into_iter().map(|b| (b.min, b.max)).collect();
            if !sweep.extending {
                boxes.push(crate::piston::retracting_base_box(Pos::new(0, 0, 0), sweep.travel));
            }
            crate::scaffolding::full_top_face(&boxes)
        } else if self.full_cubes.contains(&movement.state) {
            let (x, y, z) = sweep.travel.delta();
            let lo = [x, y, z].map(|v| -f64::from(v) * (1.0 - progress));
            crate::scaffolding::full_top_face(&[(lo, lo.map(|v| v + 1.0))])
        } else {
            progress == 1.0
                && self.scaffold_supports.contains(&movement.state)
                && !self.honey.contains(&movement.state)
        }
    }
}

impl crate::components::CrossWorld for Arc<VanillaRules> {
    fn connects(&self, kind: CrossKind, state: StateId, face: Dir) -> bool {
        self.cross_connections
            .get(&state)
            .is_some_and(|mask| mask[kind as usize] & (1 << face as u8) != 0)
    }
}

impl VanillaRules {
    /// Whether a static block in `state` connects horizontally to a wall on `face`.
    #[inline]
    pub fn wall_connects_state(&self, state: StateId, face: Dir) -> bool {
        self.wall_connections
            .get(&state)
            .is_some_and(|mask| mask & (1 << face as u8) != 0)
    }

    /// Static overhead wall coverage `([N, E, S, W, center], is_wall_post)` for `state`.
    #[inline]
    pub fn wall_cover_state(&self, state: StateId) -> ([bool; 5], bool) {
        let mut coverage = self
            .wall_coverage
            .get(&state)
            .copied()
            .unwrap_or([false; 5]);
        coverage[4] |= self.wall_post_override.contains(&state);
        (coverage, self.wall_posts.contains(&state))
    }
}

impl crate::wall::WallWorld for Arc<VanillaRules> {
    fn wall_connects(&self, ctx: &crate::TickCtx<'_>, pos: Pos, face: Dir) -> bool {
        self.wall_connects_state(ctx.world.get(pos), face)
    }
    fn wall_cover(&self, ctx: &crate::TickCtx<'_>, pos: Pos) -> ([bool; 5], bool) {
        let state = ctx.world.get(pos);
        if self.moving_pistons.contains(&state) {
            let Some(movement) = ctx.moves.iter().find(|m| m.resolve_on != u64::MAX && m.pos == pos) else {
                return ([false; 5], false);
            };
            let Some(sweep) = movement.sweep else {
                return ([false; 5], false);
            };
            let progress =
                (1.0 - movement.resolve_on.saturating_sub(ctx.tick) as f64 * 0.5).max(0.0);
            let mut boxes = if movement.source_piston {
                crate::piston::shove_shape_boxes(Pos::new(0, 0, 0), sweep, progress, true)
                    .into_iter()
                    .map(|b| (b.min, b.max))
                    .collect::<Vec<_>>()
            } else {
                let (x, y, z) = sweep.travel.delta();
                let offset = [x, y, z].map(|v| -f64::from(v) * (1.0 - progress));
                self.wall_boxes
                    .get(&movement.state)
                    .into_iter()
                    .flatten()
                    .map(|(lo, hi)| {
                        (
                            std::array::from_fn(|i| lo[i] + offset[i]),
                            std::array::from_fn(|i| hi[i] + offset[i]),
                        )
                    })
                    .collect()
            };
            if movement.source_piston && !sweep.extending {
                boxes.push(crate::piston::retracting_base_box(
                    Pos::new(0, 0, 0),
                    sweep.travel,
                ));
            }
            let mut coverage = crate::wall::bottom_cover(&boxes);
            coverage[4] |= self.wall_post_override.contains(&state);
            (coverage, self.wall_posts.contains(&state))
        } else {
            self.wall_cover_state(state)
        }
    }
}

impl VanillaRules {
    #[inline]
    fn container_slots_fast(&self, state: StateId) -> Option<u32> {
        let raw = state.raw() as usize;
        if let Some(&s) = self.container_slots_table.get(raw) {
            return (s > 0).then_some(u32::from(s));
        }
        self.containers.get(&state).copied()
    }

    #[inline]
    fn container_segments_inline(&self, world: &World, pos: Pos) -> Option<([(Pos, u32); 2], usize)> {
        let state = world.get(pos);
        let slots = self.container_slots_fast(state)?;
        if let Some((first, dir)) = self.chest_halves.get(&state) {
            let partner = pos.offset(*dir);
            let partner_state = world.get(partner);
            if let Some((partner_first, partner_dir)) = self.chest_halves.get(&partner_state) {
                if *partner_first != *first && partner.offset(*partner_dir) == pos {
                    let partner_slots = self.container_slots_fast(partner_state).unwrap_or(slots);
                    return Some(if *first {
                        ([(pos, slots), (partner, partner_slots)], 2)
                    } else {
                        ([(partner, partner_slots), (pos, slots)], 2)
                    });
                }
            }
        }
        Some(([(pos, slots), (pos, 0)], 1))
    }

    /// Check direct emission of a preloaded `pinfo` cell toward a piston.
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn piston_info_emits(
        &self,
        info: u32,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        origin_pos: Pos,
        dir_from_origin: Dir,
        toward: Dir,
        toward_code: u32,
        saw_comparator: &mut bool,
    ) -> bool {
        if info & INFO_POWERED != 0 {
            let only = (info >> SHIFT_EMIT_ONLY) & 7;
            let except = (info >> SHIFT_EMIT_EXCEPT) & 7;
            if (only == 0 || only == toward_code) && (except == 0 || except != toward_code) {
                let emitted = if info & INFO_COMPARATOR != 0 {
                    *saw_comparator = true;
                    outs.get(&origin_pos.offset(dir_from_origin))
                        .copied()
                        .unwrap_or(0)
                } else {
                    ((info >> SHIFT_LEVEL) & 15) as u8
                };
                if emitted > 0 {
                    return true;
                }
            }
        } else if info & INFO_LIT_WIRE != 0 {
            match toward {
                Dir::Down => return true,
                Dir::Up => {}
                side => {
                    if crate::wire::connects_toward_fast(
                        self,
                        world,
                        origin_pos.offset(dir_from_origin),
                        info & INFO_WIRE_CONNECTED != 0,
                        side,
                    ) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Check whether a conductor at `cell_idx` receives strong power or lit wire
    /// from any of its 6 neighbors (given preloaded `[Down, Up, N, S, W, E]` info
    /// values; pass `u32::MAX` for any slot not yet loaded).
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn piston_conductor_powers_preloaded(
        &self,
        pinfo: &[u32],
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        states: &[StateId],
        steps: &[(Dir, isize, Dir, u32); 6],
        cell_idx: usize,
        origin_pos: Pos,
        dir_from_origin: Dir,
        skip_sidx: usize,
        pre: [u32; 6],
        saw_comparator: &mut bool,
    ) -> bool {
        #[inline(always)]
        fn resolve(pinfo: &[u32], states: &[StateId], idx: usize, v: u32) -> u32 {
            if v != u32::MAX {
                v
            } else {
                pinfo.get(states[idx].raw() as usize).copied().unwrap_or(0)
            }
        }
        let i0 = resolve(pinfo, states, cell_idx.wrapping_add_signed(steps[0].1), pre[0]);
        let i1 = resolve(pinfo, states, cell_idx.wrapping_add_signed(steps[1].1), pre[1]);
        let i2 = resolve(pinfo, states, cell_idx.wrapping_add_signed(steps[2].1), pre[2]);
        let i3 = resolve(pinfo, states, cell_idx.wrapping_add_signed(steps[3].1), pre[3]);
        let i4 = resolve(pinfo, states, cell_idx.wrapping_add_signed(steps[4].1), pre[4]);
        let i5 = resolve(pinfo, states, cell_idx.wrapping_add_signed(steps[5].1), pre[5]);
        if (i0 | i1 | i2 | i3 | i4 | i5) & (INFO_STRONG_POWERED | INFO_LIT_WIRE) == 0 {
            return false;
        }
        let infos = [i0, i1, i2, i3, i4, i5];
        let cell_pos = origin_pos.offset(dir_from_origin);
        for (si, &(sdir, _, st, st_code)) in steps.iter().enumerate() {
            if si == skip_sidx {
                continue;
            }
            let sinfo = infos[si];
            if sinfo & (INFO_STRONG_POWERED | INFO_LIT_WIRE) == 0 {
                continue;
            }
            if (sinfo & INFO_STRONG_POWERED != 0)
                && (((sinfo >> SHIFT_STRONG_INTO) & 7) == st_code)
            {
                let only = (sinfo >> SHIFT_EMIT_ONLY) & 7;
                let except = (sinfo >> SHIFT_EMIT_EXCEPT) & 7;
                if (only == 0 || only == st_code) && (except == 0 || except != st_code) {
                    let emitted = if sinfo & INFO_COMPARATOR != 0 {
                        *saw_comparator = true;
                        outs.get(&cell_pos.offset(sdir)).copied().unwrap_or(0)
                    } else {
                        ((sinfo >> SHIFT_LEVEL) & 15) as u8
                    };
                    if emitted > 0 {
                        return true;
                    }
                }
            } else if sinfo & INFO_LIT_WIRE != 0 {
                match st {
                    Dir::Down => return true,
                    Dir::Up => {}
                    side => {
                        if crate::wire::connects_toward_fast(
                            self,
                            world,
                            cell_pos.offset(sdir),
                            sinfo & INFO_WIRE_CONNECTED != 0,
                            side,
                        ) {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn piston_conductor_powers(
        &self,
        pinfo: &[u32],
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        states: &[StateId],
        steps: &[(Dir, isize, Dir, u32); 6],
        cell_idx: usize,
        origin_pos: Pos,
        dir_from_origin: Dir,
        skip_sidx: usize,
        saw_comparator: &mut bool,
    ) -> bool {
        self.piston_conductor_powers_preloaded(
            pinfo,
            world,
            outs,
            states,
            steps,
            cell_idx,
            origin_pos,
            dir_from_origin,
            skip_sidx,
            [u32::MAX; 6],
            saw_comparator,
        )
    }
}

/// `SculkSensorBlock.getAnalogOutputSignal`: the frequency of the vibration
/// that set it off.
fn sensor_signal(world: &World, pos: Pos) -> u8 {
    use crate::{sculk::Listening, world::Working};
    match world.working.get(&pos) {
        Some(Working::Sculk(Listening::Active { frequency })) => *frequency,
        _ => 0,
    }
}

impl PowerSource for VanillaRules {
    /// A block in flight holds nothing until it has arrived. A retracting piston
    /// keeps its back.
    fn holds_attachment(&self, ctx: &crate::TickCtx<'_>, pos: Pos, face: Dir) -> bool {
        let state = ctx.world.get(pos);
        if !self.moving_pistons.contains(&state) {
            return self.sturdy_face(state, face);
        }
        let Some(movement) = ctx.moves.iter().find(|m| m.resolve_on != u64::MAX && m.pos == pos)
        else {
            return false;
        };
        if movement.source_piston && movement.sweep.is_some_and(|sweep| !sweep.extending) {
            let base = ctx.states.descriptor(movement.state).unwrap_or_default();
            return crate::state::prop(base, "facing") == Some(face.opposite().name());
        }
        // `MovingPistonBlock` inherits `getBlockSupportShape` -> `getCollisionShape`
        // (not the carried block's `getBlockSupportShape`), so a carried honey block
        // still exposes its inset 1..15 collision box and cannot hold rigid support.
        movement.resolve_on <= ctx.tick
            && self.sturdy_face(movement.state, face)
            && !self.honey.contains(&movement.state)
    }

    fn analog_signal(
        &self,
        world: &World,
        inventories: &crate::inventory::InventoryMap,
        carts: &[crate::minecart::MinecartState],
        pos: Pos,
    ) -> Option<u8> {
        if !world.creaking_hearts.is_empty() {
            if let Some((_, signal)) = world.creaking_hearts.get(&pos) {
                return Some(*signal);
            }
        }
        let state = world.get(pos);
        if !self.analog_kind.is_empty() {
            let raw = state.raw() as usize;
            let kind = self.analog_kind.get(raw).copied().unwrap_or(0);
            match kind {
                0 => return None,
                1..=16 => return Some(kind - 1),
                17 => {
                    // Plain single-block container (barrel, hopper, dropper, dispenser, furnace, shulker).
                    let rules_ptr = self.power_info.as_ptr() as usize;
                    let memo_slot = world.memo_analog_get(rules_ptr, pos, state);
                    if let Some((_, Some(cached))) = memo_slot {
                        return Some(cached);
                    }
                    let slots = u32::from(self.container_slots_table[raw]);
                    let sig = match inventories.get(&pos) {
                        None => 0,
                        Some(inv) if inv.stacks.is_empty() => 0,
                        Some(inv) => {
                            let mut fullness = 0.0f32;
                            for stack in &inv.stacks {
                                fullness += f32::from(stack.count) / f32::from(max_stack(&stack.id));
                            }
                            crate::inventory::analog_from(fullness, slots)
                        }
                    };
                    if let Some((idx, _)) = memo_slot {
                        world.memo_analog_put(rules_ptr, idx, state, sig);
                    }
                    return Some(sig);
                }
                19 => {
                    return Some(
                        inventories
                            .get(&pos)
                            .map_or(0, crate::inventory::Inventory::crafter_signal),
                    );
                }
                20 => {
                    return Some(
                        inventories
                            .get(&pos)
                            .and_then(|inv| inv.stacks.first())
                            .and_then(|disc| crate::components::jukebox_song(&disc.id))
                            .map_or(0, |(strength, _)| strength),
                    );
                }
                22 => {
                    return Some(
                        inventories
                            .get(&pos)
                            .map_or(0, crate::inventory::Inventory::kept_signal),
                    );
                }
                23 => return Some(sensor_signal(world, pos)),
                _ => {} // 18 (chest) and 21 (detector rail) fall through below.
            }
        }
        // State-derived reads first: a composter's level is its signal.
        if let Some(level) = self.state_analog.get(&state) {
            return Some(*level);
        }
        if self.kept_signals.contains(&state) {
            return Some(
                inventories
                    .get(&pos)
                    .map_or(0, crate::inventory::Inventory::kept_signal),
            );
        }
        if self.sensors.contains(&state) {
            return Some(sensor_signal(world, pos));
        }
        // JukeboxBlock.getAnalogOutputSignal depends on the disc, even
        // after playback ends. Ordinary container fullness does not apply.
        if self.jukeboxes.contains(&state) {
            return Some(
                inventories
                    .get(&pos)
                    .and_then(|inv| inv.stacks.first())
                    .and_then(|disc| crate::components::jukebox_song(&disc.id))
                    .map_or(0, |(strength, _)| strength),
            );
        }
        if self.crafters.contains(&state) {
            return Some(
                inventories
                    .get(&pos)
                    .map_or(0, crate::inventory::Inventory::crafter_signal),
            );
        }
        // `DetectorRailBlock.getAnalogOutputSignal`: a comparator behind a
        // detector rail reads the fullness of the first container cart in
        // the rail's search box — the cell, inset 0.2 on the horizontals and
        // 0.8 tall (`getSearchShape`). A rail with no cart reads 0.
        if self.detector_rails.contains(&state) {
            let (bmin, bmax) = (
                [
                    f64::from(pos.x) + 0.2,
                    f64::from(pos.y),
                    f64::from(pos.z) + 0.2,
                ],
                [
                    f64::from(pos.x) + 0.8,
                    f64::from(pos.y) + 0.8,
                    f64::from(pos.z) + 0.8,
                ],
            );
            let cart = carts.iter().find(|cart| {
                if cart.removed {
                    return false;
                }
                let Some(_) = cart.inventory.as_ref() else {
                    return false;
                };
                let (emin, emax) = crate::minecart::cart_aabb(cart.pos);
                (0..3).all(|axis| emin[axis] < bmax[axis] && emax[axis] > bmin[axis])
            });
            return Some(cart.map_or(0, |cart| {
                let inv = cart.inventory.as_ref().expect("filtered above");
                crate::inventory::analog_from(
                    inv.stacks
                        .iter()
                        .map(|stack| f32::from(stack.count) / f32::from(max_stack(&stack.id)))
                        .sum(),
                    inv.slots,
                )
            }));
        }
        // `ChestBlock.getAnalogOutputSignal` goes through `getContainer`,
        // and a *blocked* chest — a solid block sitting on it (or vanilla's
        // cat, unmodelled) — answers null there: the comparator reads 0 from
        // a chest whose lid cannot open, whatever the slots hold.
        // lithium's comparator_update_collection turns exactly this on and
        // off by pistoning the concrete above its chests.
        if self.lidded_chests.contains(&world.get(pos))
            && self.is_solid_at(world, Pos::new(pos.x, pos.y + 1, pos.z))
        {
            return Some(0);
        }
        // Segments, so a double chest reads as its combined 54 slots. The
        // *block's* slot count is authoritative: an inventory materialised by
        // a runtime insertion (a hopper pushing into a container the save
        // left empty) is stored with `slots: 0`, and reading fullness against
        // that would call every such container empty forever — which parked
        // lithium's hopper_transfer_speed item at its relay dropper. An
        // absent inventory is an empty container: a real 0, not an absence.
        let (segments, seg_len) = self.container_segments_inline(world, pos)?;
        let mut slots = 0u32;
        let mut fullness = 0.0f32;
        for &(seg_pos, seg_slots) in &segments[..seg_len] {
            slots += seg_slots;
            if let Some(inv) = inventories.get(&seg_pos) {
                for stack in &inv.stacks {
                    fullness += f32::from(stack.count) / f32::from(max_stack(&stack.id));
                }
            }
        }
        Some(crate::inventory::analog_from(fullness, slots))
    }

    #[inline]
    fn is_conductor(&self, world: &World, pos: Pos) -> bool {
        let state = world.get(pos);
        if !self.power_info.is_empty() {
            return self.info(state) & INFO_CONDUCTOR != 0;
        }
        self.conductors.contains(&state)
    }

    fn leaf_distance(&self, world: &World, pos: Pos) -> u8 {
        let state = world.get(pos);
        if self.logs.contains(&state) {
            return 0;
        }
        self.leaf_distance.get(&state).copied().unwrap_or(7)
    }

    fn container_slots_at(&self, world: &World, pos: Pos) -> Option<u32> {
        self.container_slots_fast(world.get(pos))
    }

    fn container_segments(&self, world: &World, pos: Pos) -> Option<Vec<(Pos, u32)>> {
        let (segs, len) = self.container_segments_inline(world, pos)?;
        Some(segs[..len].to_vec())
    }

    #[inline]
    fn container_segments_fast(&self, world: &World, pos: Pos) -> Option<([(Pos, u32); 2], usize)> {
        self.container_segments_inline(world, pos)
    }

    #[inline]
    fn hopper_at(&self, world: &World, pos: Pos) -> bool {
        let state = world.get(pos);
        if !self.extra_flags.is_empty() {
            return (self.extra_flags.get(state.raw() as usize).copied().unwrap_or(0) & (1 << 1))
                != 0;
        }
        self.hoppers.contains(&state)
    }

    #[inline]
    fn crafter_at(&self, world: &World, pos: Pos) -> bool {
        let state = world.get(pos);
        if !self.extra_flags.is_empty() {
            return (self.extra_flags.get(state.raw() as usize).copied().unwrap_or(0) & (1 << 2))
                != 0;
        }
        self.crafters.contains(&state)
    }

    #[inline]
    fn composter_level(&self, world: &World, pos: Pos) -> Option<u8> {
        let state = world.get(pos);
        if !self.composter_level_table.is_empty() {
            let lvl = self
                .composter_level_table
                .get(state.raw() as usize)
                .copied()
                .unwrap_or(u8::MAX);
            return (lvl != u8::MAX).then_some(lvl);
        }
        self.composters.get(&state).copied()
    }

    fn max_stack_of(&self, id: &str) -> u8 {
        max_stack(id)
    }

    #[inline]
    fn rail_shape(&self, world: &World, pos: Pos) -> Option<(crate::minecart::RailShape, bool)> {
        self.rail_shapes.get(&world.get(pos)).copied()
    }

    fn is_detector_rail(&self, world: &World, pos: Pos) -> bool {
        self.detector_rails.contains(&world.get(pos))
    }

    fn rail_support_at(&self, ctx: &crate::TickCtx<'_>, pos: Pos) -> bool {
        // The activator rail in the 6x6 door remains supported while its
        // lower neighbour is itself in motion (tick 12), except when the
        // carried block is honey (`MovingPistonBlock` delegates
        // `getBlockSupportShape` -> `getCollisionShape`, which for honey is
        // the inset 1..15 box without a top face).
        let state = ctx.world.get(pos);
        if self.moving_pistons.contains(&state) {
            let carried_is_honey = ctx.moves.iter().any(|m| {
                m.resolve_on != u64::MAX && m.pos == pos && self.honey.contains(&m.state)
            }) || ctx
                .world
                .landing_carried_state(pos)
                .is_some_and(|s| self.honey.contains(&s));
            return !carried_is_honey;
        }
        if !self.extra_flags.is_empty() {
            return (self.extra_flags.get(state.raw() as usize).copied().unwrap_or(0) & (1 << 0))
                != 0;
        }
        self.scaffold_supports.contains(&state)
    }

    #[inline]
    fn powered_rail_at(
        &self,
        world: &World,
        pos: Pos,
        block: &str,
    ) -> Option<Option<(crate::minecart::RailShape, bool)>> {
        if self.power_info.is_empty() {
            return None;
        }
        let state = world.get(pos);
        if state == StateId::AIR {
            return Some(None);
        }
        let want_activator = match block {
            "minecraft:powered_rail" => false,
            "minecraft:activator_rail" => true,
            _ => return None,
        };
        let found = self
            .powered_rail_table
            .get(state.raw() as usize)
            .copied()
            .flatten()
            .filter(|&(is_activator, _, _)| is_activator == want_activator)
            .map(|(_, shape, powered)| (shape, powered));
        Some(found)
    }

    #[inline]
    fn powered_rail_table(&self) -> Option<&[Option<(bool, crate::minecart::RailShape, bool)>]> {
        (!self.powered_rail_table.is_empty()).then_some(self.powered_rail_table.as_slice())
    }

    #[inline]
    fn is_solid_at(&self, world: &World, pos: Pos) -> bool {
        let state = world.get(pos);
        if !self.power_info.is_empty() {
            return self.info(state) & INFO_FULL_CUBE != 0;
        }
        self.full_cubes.contains(&state)
    }

    fn piston_is_powered(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        facing: Dir,
    ) -> bool {
        if !self.power_info.is_empty() {
            if let Some(reader) = world.piston_reader(pos) {
                let pinfo = self.power_info_slice();
                let rules_ptr = pinfo.as_ptr() as usize;
                let base = reader.base;
                if let Some(cached) = world.memo_piston_get(rules_ptr, base, facing) {
                    return cached;
                }
                if world.no_power_near_interior(rules_ptr, pos, 3) {
                    world.memo_piston_put(rules_ptr, base, facing, false);
                    return false;
                }
                let states = reader.states;
                let row = reader.row;
                let layer = reader.layer;
                let up_base = base.wrapping_add_signed(layer);

                #[inline(always)]
                fn load_info(pinfo: &[u32], states: &[StateId], idx: usize) -> u32 {
                    pinfo
                        .get(states[idx].raw() as usize)
                        .copied()
                        .unwrap_or(0)
                }

                let skip_idx = match facing {
                    Dir::Down => 0usize,
                    Dir::Up => 1,
                    Dir::North => 2,
                    Dir::South => 3,
                    Dir::West => 4,
                    Dir::East => 5,
                };
                let di_raw = [
                    load_info(pinfo, states, base.wrapping_add_signed(-layer)),
                    load_info(pinfo, states, up_base),
                    load_info(pinfo, states, base.wrapping_add_signed(-row)),
                    load_info(pinfo, states, base.wrapping_add_signed(row)),
                    load_info(pinfo, states, base.wrapping_add_signed(-1)),
                    load_info(pinfo, states, base.wrapping_add_signed(1)),
                ];
                let mut di = di_raw;
                di[skip_idx] = 0;
                let steps: [(Dir, isize, Dir, u32); 6] = [
                    (Dir::Down, -layer, Dir::Up, 2),
                    (Dir::Up, layer, Dir::Down, 1),
                    (Dir::North, -row, Dir::South, 4),
                    (Dir::South, row, Dir::North, 3),
                    (Dir::West, -1, Dir::East, 6),
                    (Dir::East, 1, Dir::West, 5),
                ];
                let mut saw_comparator = false;
                let di_or = di[0] | di[1] | di[2] | di[3] | di[4] | di[5];
                // Check direct emitters BEFORE loading the 5 QC neighbors (`qi`):
                // an already-powered piston returns immediately, skipping 5 world loads.
                if di_or & (INFO_POWERED | INFO_LIT_WIRE) != 0 {
                    for (i, &info) in di.iter().enumerate() {
                        if info & (INFO_POWERED | INFO_LIT_WIRE) != 0 {
                            let (dir, _, toward, toward_code) = steps[i];
                            if self.piston_info_emits(
                                info,
                                world,
                                outs,
                                pos,
                                dir,
                                toward,
                                toward_code,
                                &mut saw_comparator,
                            ) {
                                if !saw_comparator {
                                    world.memo_piston_put(rules_ptr, base, facing, true);
                                }
                                return true;
                            }
                        }
                    }
                }
                let qi = [
                    load_info(pinfo, states, up_base.wrapping_add_signed(layer)),
                    load_info(pinfo, states, up_base.wrapping_add_signed(-row)),
                    load_info(pinfo, states, up_base.wrapping_add_signed(row)),
                    load_info(pinfo, states, up_base.wrapping_add_signed(-1)),
                    load_info(pinfo, states, up_base.wrapping_add_signed(1)),
                ];
                let qi_or = qi[0] | qi[1] | qi[2] | qi[3] | qi[4];
                let or_all = di_or | qi_or;
                if or_all & (INFO_POWERED | INFO_LIT_WIRE | INFO_CONDUCTOR) == 0 {
                    if !saw_comparator {
                        world.memo_piston_put(rules_ptr, base, facing, false);
                    }
                    return false;
                }
                let up_pos = Pos::new(pos.x, pos.y + 1, pos.z);
                if qi_or & (INFO_POWERED | INFO_LIT_WIRE) != 0 {
                    for (i, &info) in qi.iter().enumerate() {
                        if info & (INFO_POWERED | INFO_LIT_WIRE) != 0 {
                            let (dir, _, toward, toward_code) = steps[i + 1];
                            if self.piston_info_emits(
                                info,
                                world,
                                outs,
                                up_pos,
                                dir,
                                toward,
                                toward_code,
                                &mut saw_comparator,
                            ) {
                                if !saw_comparator {
                                    world.memo_piston_put(rules_ptr, base, facing, true);
                                }
                                return true;
                            }
                        }
                    }
                }
                if or_all & INFO_CONDUCTOR == 0 {
                    if !saw_comparator {
                        world.memo_piston_put(rules_ptr, base, facing, false);
                    }
                    return false;
                }
                const OPP_IDX: [usize; 6] = [1, 0, 3, 2, 5, 4];
                for (i, &info) in di.iter().enumerate() {
                    if info & INFO_CONDUCTOR != 0 {
                        // `i == 1` is `up_pos`, whose 5 non-Down neighbors are
                        // already loaded in `qi[0..5]`: skip reloading them!
                        if i == 1 {
                            if (qi[0] | qi[1] | qi[2] | qi[3] | qi[4])
                                & (INFO_STRONG_POWERED | INFO_LIT_WIRE)
                                == 0
                            {
                                continue;
                            }
                            for (qidx, &sinfo) in qi.iter().enumerate() {
                                if sinfo & (INFO_STRONG_POWERED | INFO_LIT_WIRE) == 0 {
                                    continue;
                                }
                                let (sdir, _, st, st_code) = steps[qidx + 1];
                                if (sinfo & INFO_STRONG_POWERED != 0)
                                    && (((sinfo >> SHIFT_STRONG_INTO) & 7) == st_code)
                                {
                                    let only = (sinfo >> SHIFT_EMIT_ONLY) & 7;
                                    let except = (sinfo >> SHIFT_EMIT_EXCEPT) & 7;
                                    if (only == 0 || only == st_code)
                                        && (except == 0 || except != st_code)
                                    {
                                        if sinfo & INFO_COMPARATOR != 0 {
                                            saw_comparator = true;
                                            if outs
                                                .get(&up_pos.offset(sdir))
                                                .copied()
                                                .unwrap_or(0)
                                                > 0
                                            {
                                                return true;
                                            }
                                        } else {
                                            if !saw_comparator {
                                                world.memo_piston_put(rules_ptr, base, facing, true);
                                            }
                                            return true;
                                        }
                                    }
                                }
                                if sinfo & INFO_LIT_WIRE != 0 {
                                    let wire_powers = match st {
                                        Dir::Down => true,
                                        Dir::Up => false,
                                        side => crate::wire::connects_toward_fast(
                                            self,
                                            world,
                                            up_pos.offset(sdir),
                                            sinfo & INFO_WIRE_CONNECTED != 0,
                                            side,
                                        ),
                                    };
                                    if wire_powers {
                                        if !saw_comparator {
                                            world.memo_piston_put(rules_ptr, base, facing, true);
                                        }
                                        return true;
                                    }
                                }
                            }
                            continue;
                        }
                        let (dir, step, _, _) = steps[i];
                        let opp_i = OPP_IDX[i];
                        let mut pre = [u32::MAX; 6];
                        // `pos` itself is the piston base (never emits strong power/lit wire).
                        pre[opp_i] = 0;
                        // For horizontal neighbors `i in 2..6`, their `Up` cell is `qi[i - 1]`.
                        if i >= 2 {
                            pre[1] = qi[i - 1];
                        }
                        if self.piston_conductor_powers_preloaded(
                            pinfo,
                            world,
                            outs,
                            states,
                            &steps,
                            base.wrapping_add_signed(step),
                            pos,
                            dir,
                            opp_i,
                            pre,
                            &mut saw_comparator,
                        ) {
                            if !saw_comparator {
                                world.memo_piston_put(rules_ptr, base, facing, true);
                            }
                            return true;
                        }
                    }
                }
                for (i, &info) in qi.iter().enumerate() {
                    if info & INFO_CONDUCTOR != 0 {
                        let (dir, step, _, _) = steps[i + 1];
                        let mut pre = [u32::MAX; 6];
                        // Opposite face is `up_pos` (`di_raw[1]`).
                        pre[OPP_IDX[i + 1]] = di_raw[1];
                        // For horizontal QC neighbors `i in 1..5`, their `Down` cell is `di_raw[i + 1]`.
                        if i >= 1 {
                            pre[0] = di_raw[i + 1];
                        }
                        if self.piston_conductor_powers_preloaded(
                            pinfo,
                            world,
                            outs,
                            states,
                            &steps,
                            up_base.wrapping_add_signed(step),
                            up_pos,
                            dir,
                            usize::MAX,
                            pre,
                            &mut saw_comparator,
                        ) {
                            if !saw_comparator {
                                world.memo_piston_put(rules_ptr, base, facing, true);
                            }
                            return true;
                        }
                    }
                }
                if !saw_comparator {
                    world.memo_piston_put(rules_ptr, base, facing, false);
                }
                return false;
            }
        }
        let has_signal = |base: Pos, skip: Dir| {
            crate::pos::ALL_DIRS
                .into_iter()
                .filter(|&dir| dir != skip)
                .any(|dir| self.is_powered(world, outs, base.offset(dir), dir.opposite()))
        };
        has_signal(pos, facing) || has_signal(pos.offset(Dir::Up), Dir::Down)
    }

    fn has_neighbor_signal(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
    ) -> bool {
        if !self.power_info.is_empty() {
            if let Some(reader) = world.local_reader(pos) {
                let pinfo = self.power_info_slice();
                let rules_ptr = pinfo.as_ptr() as usize;
                let base = reader.base;
                if let Some(cached) = world.memo_neighbor_signal_get(rules_ptr, base) {
                    return cached;
                }
                if world.no_power_near_interior(rules_ptr, pos, 2) {
                    world.memo_neighbor_signal_put(rules_ptr, base, false);
                    return false;
                }
                let states = reader.states;
                let row = reader.row;
                let layer = reader.layer;
                #[inline(always)]
                fn load_info(pinfo: &[u32], states: &[StateId], idx: usize) -> u32 {
                    pinfo
                        .get(states[idx].raw() as usize)
                        .copied()
                        .unwrap_or(0)
                }
                let di = [
                    load_info(pinfo, states, base.wrapping_add_signed(-layer)),
                    load_info(pinfo, states, base.wrapping_add_signed(layer)),
                    load_info(pinfo, states, base.wrapping_add_signed(-row)),
                    load_info(pinfo, states, base.wrapping_add_signed(row)),
                    load_info(pinfo, states, base.wrapping_add_signed(-1)),
                    load_info(pinfo, states, base.wrapping_add_signed(1)),
                ];
                let or_all = di[0] | di[1] | di[2] | di[3] | di[4] | di[5];
                if or_all & (INFO_POWERED | INFO_LIT_WIRE | INFO_CONDUCTOR) == 0 {
                    world.memo_neighbor_signal_put(rules_ptr, base, false);
                    return false;
                }
                let steps: [(Dir, isize, Dir, u32); 6] = [
                    (Dir::Down, -layer, Dir::Up, 2),
                    (Dir::Up, layer, Dir::Down, 1),
                    (Dir::North, -row, Dir::South, 4),
                    (Dir::South, row, Dir::North, 3),
                    (Dir::West, -1, Dir::East, 6),
                    (Dir::East, 1, Dir::West, 5),
                ];
                let mut saw_comparator = false;
                if or_all & (INFO_POWERED | INFO_LIT_WIRE) != 0 {
                    for (i, &info) in di.iter().enumerate() {
                        if info & (INFO_POWERED | INFO_LIT_WIRE) != 0 {
                            let (dir, _, toward, toward_code) = steps[i];
                            if self.piston_info_emits(
                                info,
                                world,
                                outs,
                                pos,
                                dir,
                                toward,
                                toward_code,
                                &mut saw_comparator,
                            ) {
                                if !saw_comparator {
                                    world.memo_neighbor_signal_put(rules_ptr, base, true);
                                }
                                return true;
                            }
                        }
                    }
                }
                if or_all & INFO_CONDUCTOR == 0 {
                    if !saw_comparator {
                        world.memo_neighbor_signal_put(rules_ptr, base, false);
                    }
                    return false;
                }
                const OPP_IDX: [usize; 6] = [1, 0, 3, 2, 5, 4];
                let self_info = load_info(pinfo, states, base);
                let self_is_strong_source = self_info & (INFO_STRONG_POWERED | INFO_LIT_WIRE) != 0;
                for (i, &info) in di.iter().enumerate() {
                    if info & INFO_CONDUCTOR != 0 {
                        let (dir, step, _, _) = steps[i];
                        let skip = if self_is_strong_source {
                            usize::MAX
                        } else {
                            OPP_IDX[i]
                        };
                        if self.piston_conductor_powers(
                            pinfo,
                            world,
                            outs,
                            states,
                            &steps,
                            base.wrapping_add_signed(step),
                            pos,
                            dir,
                            skip,
                            &mut saw_comparator,
                        ) {
                            if !saw_comparator {
                                world.memo_neighbor_signal_put(rules_ptr, base, true);
                            }
                            return true;
                        }
                    }
                }
                if !saw_comparator {
                    world.memo_neighbor_signal_put(rules_ptr, base, false);
                }
                return false;
            }
        }
        crate::pos::ALL_DIRS
            .into_iter()
            .any(|dir| self.is_powered(world, outs, pos.offset(dir), dir.opposite()))
    }

    fn is_powered(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> bool {
        if !self.power_info.is_empty() {
            let pinfo = self.power_info_slice();
            if let Some(reader) = world.local_reader(pos) {
                if world.no_power_near_interior(pinfo.as_ptr() as usize, pos, 2) {
                    return false;
                }
                let states = reader.states;
                let base = reader.base;
                let info = pinfo.get(states[base].raw() as usize).copied().unwrap_or(0);
                if info & (INFO_POWERED | INFO_LIT_WIRE | INFO_CONDUCTOR) == 0 {
                    return false;
                }
                if (info & (INFO_POWERED | INFO_LIT_WIRE) != 0)
                    && self.emitted_info(world, outs, pos, info, toward, true) > 0
                {
                    return true;
                }
                if info & INFO_CONDUCTOR == 0 {
                    return false;
                }
                let row = reader.row;
                let layer = reader.layer;
                let steps: [(Dir, isize, Dir, u32); 6] = [
                    (Dir::Down, -layer, Dir::Up, 2),
                    (Dir::Up, layer, Dir::Down, 1),
                    (Dir::North, -row, Dir::South, 4),
                    (Dir::South, row, Dir::North, 3),
                    (Dir::West, -1, Dir::East, 6),
                    (Dir::East, 1, Dir::West, 5),
                ];
                for &(dir, step, st, st_code) in &steps {
                    let sinfo = pinfo
                        .get(states[base.wrapping_add_signed(step)].raw() as usize)
                        .copied()
                        .unwrap_or(0);
                    if sinfo & (INFO_STRONG_POWERED | INFO_LIT_WIRE) == 0 {
                        continue;
                    }
                    if ((sinfo & INFO_LIT_WIRE != 0)
                        || (((sinfo >> SHIFT_STRONG_INTO) & 7) == st_code))
                        && self.emitted_info(world, outs, pos.offset(dir), sinfo, st, true) > 0
                    {
                        return true;
                    }
                }
                return false;
            }
            let state = world.get(pos);
            let info = pinfo.get(state.raw() as usize).copied().unwrap_or(0);
            if info & (INFO_POWERED | INFO_LIT_WIRE | INFO_CONDUCTOR) == 0 {
                return false;
            }
            if (info & (INFO_POWERED | INFO_LIT_WIRE) != 0)
                && self.emitted_info(world, outs, pos, info, toward, true) > 0
            {
                return true;
            }
            return (info & INFO_CONDUCTOR != 0)
                && crate::pos::ALL_DIRS
                    .into_iter()
                    .zip(world.neighbours(pos))
                    .any(|(dir, nstate)| {
                        let ninfo = pinfo.get(nstate.raw() as usize).copied().unwrap_or(0);
                        if ninfo & (INFO_STRONG_POWERED | INFO_LIT_WIRE) == 0 {
                            return false;
                        }
                        let toward = dir.opposite();
                        ((ninfo & INFO_LIT_WIRE != 0)
                            || (((ninfo >> SHIFT_STRONG_INTO) & 7) == dir_code(toward)))
                            && self.emitted_info(world, outs, pos.offset(dir), ninfo, toward, true)
                                > 0
                    });
        }
        let state = world.get(pos);
        if state == StateId::AIR {
            return false;
        }
        if self.emitted_state(world, outs, pos, state, toward, true) > 0 {
            return true;
        }
        self.conductors.contains(&state)
            && crate::pos::ALL_DIRS
                .into_iter()
                .zip(world.neighbours(pos))
                .any(|(dir, nstate)| {
                    if nstate == StateId::AIR {
                        return false;
                    }
                    let toward = dir.opposite();
                    (self.wires.contains_key(&nstate)
                        || self.strong_into.get(&nstate) == Some(&toward))
                        && self.emitted_state(
                            world,
                            outs,
                            pos.offset(dir),
                            nstate,
                            toward,
                            true,
                        ) > 0
                })
    }

    /// `Level.getSignal`: the block's own emission, and — when it conducts —
    /// the strongest strong signal into it.
    fn signal_strength(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> u8 {
        let state = world.get(pos);
        if state == StateId::AIR {
            return 0;
        }
        if !self.power_info.is_empty() {
            let info = self.info(state);
            let mut strength = self.emitted_info(world, outs, pos, info, toward, true);
            if strength < 15 && (info & INFO_CONDUCTOR != 0) {
                strength = strength.max(self.direct_signal_to(world, outs, pos, true));
            }
            return strength;
        }
        let mut strength = self.emitted_state(world, outs, pos, state, toward, true);
        if strength < 15 && self.conductors.contains(&state) {
            strength = strength.max(self.direct_signal_to(world, outs, pos, true));
        }
        strength
    }

    fn control_input_signal(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> u8 {
        let state = world.get(pos);
        if state == StateId::AIR {
            return 0;
        }
        if !self.power_info.is_empty() {
            let info = self.info(state);
            if info & INFO_REDSTONE_BLOCK != 0 {
                return 15;
            }
            if info & INFO_WIRE != 0 {
                return ((info >> SHIFT_LEVEL) & 15) as u8;
            }
            if (info & INFO_SIGNAL_SOURCE != 0)
                && (((info >> SHIFT_STRONG_INTO) & 7) == dir_code(toward))
            {
                return self.emitted_info(world, outs, pos, info, toward, false);
            }
            return 0;
        }
        if self.redstone_blocks.contains(&state) {
            15
        } else if let Some((power, _)) = self.wires.get(&state) {
            *power
        } else if self.signal_sources.contains(&state)
            && self.strong_into.get(&state) == Some(&toward)
        {
            self.emitted_state(world, outs, pos, state, toward, false)
        } else {
            0
        }
    }
    fn is_diode(&self, world: &World, pos: Pos) -> bool {
        let state = world.get(pos);
        if !self.power_info.is_empty() {
            return self.info(state) & INFO_DIODE != 0;
        }
        self.diodes.contains_key(&state)
    }
    fn diode_facing(&self, world: &World, pos: Pos) -> Option<Dir> {
        let state = world.get(pos);
        if !self.power_info.is_empty() {
            let info = self.info(state);
            return if info & INFO_DIODE != 0 {
                code_to_dir((info >> SHIFT_FACING) & 7)
            } else {
                None
            };
        }
        self.diodes.get(&state).copied()
    }
}

impl PowerSource for Arc<VanillaRules> {
    fn holds_attachment(&self, ctx: &crate::TickCtx<'_>, pos: Pos, face: Dir) -> bool {
        self.as_ref().holds_attachment(ctx, pos, face)
    }

    fn control_input_signal(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> u8 {
        self.as_ref().control_input_signal(world, outs, pos, toward)
    }
    fn leaf_distance(&self, world: &World, pos: Pos) -> u8 {
        <VanillaRules as PowerSource>::leaf_distance(self.as_ref(), world, pos)
    }

    fn piston_is_powered(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        facing: Dir,
    ) -> bool {
        <VanillaRules as PowerSource>::piston_is_powered(self.as_ref(), world, outs, pos, facing)
    }

    fn has_neighbor_signal(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
    ) -> bool {
        <VanillaRules as PowerSource>::has_neighbor_signal(self.as_ref(), world, outs, pos)
    }

    fn is_powered(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> bool {
        <VanillaRules as PowerSource>::is_powered(self.as_ref(), world, outs, pos, toward)
    }

    fn analog_signal(
        &self,
        world: &World,
        inventories: &crate::inventory::InventoryMap,
        carts: &[crate::minecart::MinecartState],
        pos: Pos,
    ) -> Option<u8> {
        <VanillaRules as PowerSource>::analog_signal(self.as_ref(), world, inventories, carts, pos)
    }

    #[inline]
    fn is_conductor(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as PowerSource>::is_conductor(self.as_ref(), world, pos)
    }

    fn container_slots_at(&self, world: &World, pos: Pos) -> Option<u32> {
        <VanillaRules as PowerSource>::container_slots_at(self.as_ref(), world, pos)
    }

    fn container_segments(&self, world: &World, pos: Pos) -> Option<Vec<(Pos, u32)>> {
        <VanillaRules as PowerSource>::container_segments(self.as_ref(), world, pos)
    }

    #[inline]
    fn container_segments_fast(&self, world: &World, pos: Pos) -> Option<([(Pos, u32); 2], usize)> {
        <VanillaRules as PowerSource>::container_segments_fast(self.as_ref(), world, pos)
    }

    #[inline]
    fn hopper_at(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as PowerSource>::hopper_at(self.as_ref(), world, pos)
    }

    #[inline]
    fn composter_level(&self, world: &World, pos: Pos) -> Option<u8> {
        <VanillaRules as PowerSource>::composter_level(self.as_ref(), world, pos)
    }

    #[inline]
    fn crafter_at(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as PowerSource>::crafter_at(self.as_ref(), world, pos)
    }

    #[inline]
    fn rail_shape(&self, world: &World, pos: Pos) -> Option<(crate::minecart::RailShape, bool)> {
        self.as_ref().rail_shape(world, pos)
    }

    fn is_detector_rail(&self, world: &World, pos: Pos) -> bool {
        self.as_ref().is_detector_rail(world, pos)
    }

    fn rail_support_at(&self, ctx: &crate::TickCtx<'_>, pos: Pos) -> bool {
        <VanillaRules as PowerSource>::rail_support_at(self.as_ref(), ctx, pos)
    }

    #[inline]
    fn powered_rail_at(
        &self,
        world: &World,
        pos: Pos,
        block: &str,
    ) -> Option<Option<(crate::minecart::RailShape, bool)>> {
        <VanillaRules as PowerSource>::powered_rail_at(self.as_ref(), world, pos, block)
    }

    #[inline]
    fn powered_rail_table(&self) -> Option<&[Option<(bool, crate::minecart::RailShape, bool)>]> {
        <VanillaRules as PowerSource>::powered_rail_table(self.as_ref())
    }

    fn max_stack_of(&self, id: &str) -> u8 {
        <VanillaRules as PowerSource>::max_stack_of(self.as_ref(), id)
    }

    #[inline]
    fn is_solid_at(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as PowerSource>::is_solid_at(self.as_ref(), world, pos)
    }

    fn is_diode(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as PowerSource>::is_diode(self.as_ref(), world, pos)
    }

    fn diode_facing(&self, world: &World, pos: Pos) -> Option<Dir> {
        <VanillaRules as PowerSource>::diode_facing(self.as_ref(), world, pos)
    }

    fn signal_strength(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> u8 {
        <VanillaRules as PowerSource>::signal_strength(self.as_ref(), world, outs, pos, toward)
    }
}

impl Movability for VanillaRules {
    #[inline]
    fn flags_table(&self) -> Option<&[u8]> {
        (!self.movability_flags.is_empty()).then_some(self.movability_flags.as_slice())
    }

    fn destroys(&self, world: &World, pos: Pos) -> bool {
        self.destroyed_by_push.contains(&world.get(pos))
    }

    fn is_movable(&self, world: &World, pos: Pos) -> bool {
        let state = world.get(pos);
        state != StateId::AIR && !self.immovable.contains(&state)
    }
    fn push_only(&self, world: &World, pos: Pos) -> bool {
        self.push_only.contains(&world.get(pos))
    }
    fn sticky(&self, world: &World, pos: Pos) -> Option<Sticky> {
        let state = world.get(pos);
        if self.slime.contains(&state) {
            Some(Sticky::Slime)
        } else if self.honey.contains(&state) {
            Some(Sticky::Honey)
        } else {
            None
        }
    }
}

impl Movability for Arc<VanillaRules> {
    #[inline]
    fn flags_table(&self) -> Option<&[u8]> {
        <VanillaRules as Movability>::flags_table(self.as_ref())
    }
    fn is_movable(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as Movability>::is_movable(self.as_ref(), world, pos)
    }

    fn destroys(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as Movability>::destroys(self.as_ref(), world, pos)
    }

    fn is_empty(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as Movability>::is_empty(self.as_ref(), world, pos)
    }

    fn push_only(&self, world: &World, pos: Pos) -> bool {
        <VanillaRules as Movability>::push_only(self.as_ref(), world, pos)
    }

    fn sticky(&self, world: &World, pos: Pos) -> Option<Sticky> {
        <VanillaRules as Movability>::sticky(self.as_ref(), world, pos)
    }
}

