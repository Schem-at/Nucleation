//! Vanilla-accurate MC 26.3 projectiles (`minecraft:arrow`,
//! `minecraft:breeze_wind_charge`, `minecraft:wind_charge`), Breeze shooting AI,
//! and virtual player look actors for `ProjectileDeflection.AIM_DEFLECT`.
//!
//! All constants, hitboxes, deflection math, and timings are derived from
//! Minecraft 26.3 (`server-26.3.jar`):
//! - `Entity.calculateViewVector(float pitch, float yaw)` + 65536-entry `Mth.SIN`
//! - `AbstractWindCharge`: `0.3125f × 0.3125f`, `y - 0.15f` AABB offset,
//!   `inertia = 1.0f`, `accelerationPower = 0.0` (becomes `0.1` on attack deflection
//!   via `AbstractHurtingProjectile.onDeflection(true)`)
//! - `AbstractArrow`: `0.5f × 0.5f`, `airDrag = 0.99f`, `gravity = 0.05`,
//!   `shouldFall()` (`inflate(0.06)`), `tickDespawn()` at `life >= 1200`
//! - `Projectile.onHit` → `onRedirectProjectile`: calls
//!   `target.deflect(AIM_DEFLECT, this.getOwner(), this.owner, true, 1.0)`
//! - `ProjectileUtil.computeMargin`: `clamp((tickCount - 2) / 20.0f, 0.0f, 0.3f)`
//! - `ProjectileUtil.getManyEntityHitResult`: uninflated check, then margin-inflated
//!   clip + raycast to entity box center + snap to uninflated hitbox
//! - `Breeze.Shoot` / `ShootWhenStuck`: `getFiringYPosition = y + 1.77f/2 + 0.3f`,
//!   `SHOOT_INITIAL_DELAY_TICKS = 15`, `SHOOT_RECOVER_DELAY_TICKS = 4`,
//!   `SHOOT_COOLDOWN_TICKS = 10`, `PROJECTILE_MOVEMENT_SCALE = 0.7f`
//! - `TargetBlock.onProjectileHit`: `getRedstoneStrength` (`1..=15`),
//!   `20` ticks for arrows, `8` ticks for wind charges.

use crate::pos::{Dir, Pos};
use crate::state::{StateId, StateRegistry};
use crate::world::World;
use std::sync::OnceLock;

/// Exact 65536-entry `net.minecraft.util.Mth.SIN` table.
fn sin_table() -> &'static [f32; 65536] {
    static TABLE: OnceLock<Box<[f32; 65536]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut arr = vec![0.0_f32; 65536].into_boxed_slice();
        for (i, slot) in arr.iter_mut().enumerate() {
            *slot = ((i as f64) * std::f64::consts::PI * 2.0 / 65536.0).sin() as f32;
        }
        arr.try_into().expect("65536 elements")
    })
}

/// Vanilla `Mth.sin(double)`.
#[inline]
pub fn mth_sin(rad: f64) -> f32 {
    let idx = ((rad * 10430.378350470453_f64) as i64 & 65535) as usize;
    sin_table()[idx]
}

/// Vanilla `Mth.cos(double)`.
#[inline]
pub fn mth_cos(rad: f64) -> f32 {
    let idx = ((rad * 10430.378350470453_f64 + 16384.0_f64) as i64 & 65535) as usize;
    sin_table()[idx]
}

/// Vanilla `Entity.calculateViewVector(float xRot, float yRot)`.
///
/// `pitch` (`xRot`): degrees, `-90` = straight up (`+Y`), `0` = horizon, `+90` = straight down (`-Y`).
/// `yaw` (`yRot`): degrees, `0` = South (`+Z`), `90` = West (`-X`), `±180` = North (`-Z`), `-90` = East (`+X`).
pub fn vanilla_view_vector(pitch: f32, yaw: f32) -> [f64; 3] {
    const DEG_TO_RAD: f32 = 0.017453292_f32;
    let f = pitch * DEG_TO_RAD;
    let g = -yaw * DEG_TO_RAD;
    let h = mth_cos(f64::from(g));
    let i = mth_sin(f64::from(g));
    let j = mth_cos(f64::from(f));
    let k = mth_sin(f64::from(f));
    [f64::from(i * j), f64::from(-k), f64::from(h * j)]
}

/// A virtual player actor supplying `getLookAngle()` for owned projectiles
/// (e.g. an arrow whose `Owner` UUID points to this player, triggering
/// `ProjectileDeflection.AIM_DEFLECT` on a `breeze_wind_charge`).
#[derive(Debug, Clone, PartialEq)]
pub struct VirtualPlayer {
    /// Player UUID in vanilla 4-int NBT form (`[I; a, b, c, d]`).
    pub uuid: [i32; 4],
    /// Player feet position in structure-local coordinates.
    pub pos: [f64; 3],
    /// Horizontal look angle (`yRot`), in degrees.
    pub yaw: f32,
    /// Vertical look angle (`xRot`), in degrees.
    pub pitch: f32,
}

impl VirtualPlayer {
    /// Vanilla `Entity.getLookAngle()`.
    pub fn look_angle(&self) -> [f64; 3] {
        vanilla_view_vector(self.pitch, self.yaw)
    }
}

/// Live `minecraft:arrow` projectile state.
#[derive(Debug, Clone, PartialEq)]
pub struct ArrowState {
    /// Trace-stable entity id.
    pub id: u32,
    /// Position in structure-local coordinates.
    pub pos: [f64; 3],
    /// Position at the start of the current tick (for swept `entityInside` checks).
    pub prev_pos: [f64; 3],
    /// Velocity in blocks/tick.
    pub vel: [f64; 3],
    /// Optional 4-int UUID of the shooter (`Owner` NBT tag).
    pub owner: Option<[i32; 4]>,
    /// Whether the arrow is currently embedded in a block (`inGround`).
    pub in_ground: bool,
    /// Canonical descriptor of the block state the arrow is embedded in (`inBlockState`).
    pub last_state: Option<String>,
    /// Cached interned `StateId` matching `last_state` for O(1) per-tick checks.
    pub last_state_id: Option<StateId>,
    /// Ticks spent embedded in ground (`life`; despawns at 1200).
    pub life: u32,
    /// Total ticks existed (`Entity.tickCount`, feeds `ProjectileUtil.computeMargin`).
    pub tick_count: u32,
    /// `pickup` byte (`0` = disallowed, `1` = allowed, `2` = creative only).
    pub pickup: u8,
    /// `damage` double (default `2.0`).
    pub damage: f64,
    /// `LeftOwner` flag.
    pub left_owner: bool,
    /// Entity id of the Breeze that last deflected this arrow, ignored by
    /// `canHitEntity` until the arrow moves clear (`Projectile.checkLeftOwner`).
    pub deflected_by_entity_id: Option<u32>,
    /// Marked for removal at end of tick.
    pub removed: bool,
}

impl ArrowState {
    /// `EntityType.ARROW`: `0.5f × 0.5f`.
    pub fn aabb(&self) -> ([f64; 3], [f64; 3]) {
        arrow_aabb_at(self.pos)
    }
}

/// `EntityType.ARROW` (`0.5f × 0.5f`) AABB at a given position.
#[inline]
pub fn arrow_aabb_at(pos: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let half = f64::from(0.5_f32) * 0.5;
    let h = f64::from(0.5_f32);
    (
        [pos[0] - half, pos[1], pos[2] - half],
        [pos[0] + half, pos[1] + h, pos[2] + half],
    )
}

/// Whether an arrow AABB (`0.5f × 0.5f`) swept along `[start, end]` intersects `[bmin, bmax]`.
///
/// Exact Minkowski-sum check: `arrow_aabb_at(p)` overlaps `[bmin, bmax]` iff `p` lies inside
/// `[bmin.x - 0.25, bmin.y - 0.5, bmin.z - 0.25] .. [bmax.x + 0.25, bmax.y, bmax.z + 0.25]`.
#[inline]
pub fn arrow_segment_intersects_box(
    start: [f64; 3],
    end: [f64; 3],
    bmin: [f64; 3],
    bmax: [f64; 3],
) -> bool {
    let half = f64::from(0.5_f32) * 0.5;
    let h = f64::from(0.5_f32);
    let mmin = [bmin[0] - half, bmin[1] - h, bmin[2] - half];
    let mmax = [bmax[0] + half, bmax[1], bmax[2] + half];
    if start[0] > mmin[0]
        && start[0] < mmax[0]
        && start[1] > mmin[1]
        && start[1] < mmax[1]
        && start[2] > mmin[2]
        && start[2] < mmax[2]
    {
        return true;
    }
    if end[0] > mmin[0]
        && end[0] < mmax[0]
        && end[1] > mmin[1]
        && end[1] < mmax[1]
        && end[2] > mmin[2]
        && end[2] < mmax[2]
    {
        return true;
    }
    aabb_clip(mmin, mmax, start, end).is_some()
}

/// Live `minecraft:breeze_wind_charge` or `minecraft:wind_charge` projectile state.
#[derive(Debug, Clone, PartialEq)]
pub struct WindChargeState {
    /// Trace-stable entity id.
    pub id: u32,
    /// Registry id (`minecraft:breeze_wind_charge` or `minecraft:wind_charge`).
    pub kind: String,
    /// Position in structure-local coordinates.
    pub pos: [f64; 3],
    /// Velocity in blocks/tick.
    pub vel: [f64; 3],
    /// `AbstractHurtingProjectile.accelerationPower` (`0.0` initially for wind
    /// charges; becomes `0.1` upon attack deflection via `onDeflection(true)`).
    pub acceleration_power: f64,
    /// Optional 4-int UUID of the current owner (updated on `AIM_DEFLECT`).
    pub owner: Option<[i32; 4]>,
    /// Entity id of the shooter (e.g. the Breeze that fired it) so it does not
    /// collide with its own shooter before leaving.
    pub shooter_entity_id: Option<u32>,
    /// Ticks existed (`Entity.tickCount`).
    pub tick_count: u32,
    /// Whether this wind charge was already deflected by a projectile.
    pub deflected: bool,
    /// Marked for removal at end of tick.
    pub removed: bool,
}

impl WindChargeState {
    /// Exact `AbstractWindCharge.makeBoundingBox(pos)`:
    /// `width = 0.3125f`, `height = 0.3125f`, `y0 = pos.y - 0.15f`.
    pub fn aabb(&self) -> ([f64; 3], [f64; 3]) {
        let half = f64::from(0.3125_f32 / 2.0_f32);
        let h = f64::from(0.3125_f32);
        let y0 = self.pos[1] - f64::from(0.15_f32);
        (
            [self.pos[0] - half, y0, self.pos[2] - half],
            [self.pos[0] + half, y0 + h, self.pos[2] + half],
        )
    }

    /// Explosion radius (`BreezeWindCharge = 3.0f`, `WindCharge = 1.2f`).
    pub fn explosion_radius(&self) -> f64 {
        if self.kind == "minecraft:breeze_wind_charge" {
            3.0
        } else {
            f64::from(1.2_f32)
        }
    }
}

/// Phase of a mounted Breeze's vanilla `Shoot` / `ShootWhenStuck` AI cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreezeShootPhase {
    /// Waiting for cooldown (`BREEZE_SHOOT_COOLDOWN`, 10 ticks).
    Cooldown(u32),
    /// Inhaling / charging (`BREEZE_SHOOT_CHARGING`, 15 ticks).
    Charging(u32),
    /// Recovering after firing (`BREEZE_SHOOT_RECOVERING`, 4 ticks).
    Recovering(u32),
}

/// Per-Breeze AI state for mounted `minecraft:breeze` entities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreezeAiState {
    /// Remaining `minecraft:breeze_shoot` memory TTL (refreshed to 60 by `ShootWhenStuck` while riding).
    pub shoot_memory_ttl: u32,
    /// Current shoot state machine phase.
    pub phase: BreezeShootPhase,
}

impl Default for BreezeAiState {
    fn default() -> Self {
        Self {
            shoot_memory_ttl: 60,
            // Start charging immediately when `breeze_shoot` memory is present.
            phase: BreezeShootPhase::Charging(15),
        }
    }
}

/// `Breeze.getFiringYPosition()` = `y + 1.77f / 2.0f + 0.3f`.
#[inline]
pub fn breeze_firing_y(breeze_y: f64) -> f64 {
    breeze_y + f64::from(1.77_f32 / 2.0_f32) + f64::from(0.3_f32)
}

/// `ProjectileUtil.computeMargin(entity)`:
/// `max(0.0f, min(0.3f, (tickCount - 2) / 20.0f))`.
#[inline]
pub fn compute_projectile_margin(tick_count: u32) -> f64 {
    let raw = ((tick_count as i32 - 2) as f32) / 20.0_f32;
    f64::from(raw.clamp(0.0_f32, 0.3_f32))
}

/// Exact `TargetBlock.getRedstoneStrength(hit, hitLocation)` (`1..=15`).
pub fn target_redstone_strength(hit_loc: [f64; 3], face: Dir) -> u8 {
    let fx = (hit_loc[0] - hit_loc[0].floor() - 0.5).abs();
    let fy = (hit_loc[1] - hit_loc[1].floor() - 0.5).abs();
    let fz = (hit_loc[2] - hit_loc[2].floor() - 0.5).abs();
    let max_dev = match face.axis() {
        1 => fx.max(fz),
        2 => fx.max(fy),
        _ => fy.max(fz),
    };
    let normalized = ((0.5 - max_dev) / 0.5).clamp(0.0, 1.0);
    ((15.0 * normalized).ceil() as i32).max(1) as u8
}

/// A hit against a block along a ray segment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockRayHit {
    /// Grid cell of the hit block.
    pub block_pos: Pos,
    /// Exact world-space impact coordinates.
    pub hit_loc: [f64; 3],
    /// Face normal direction of the struck surface.
    pub face: Dir,
    /// Normalized ray parameter `t ∈ [0.0, 1.0]`.
    pub t: f64,
}

/// Exact vanilla `AABB.clip(from, to)` slab intersection.
///
/// Returns `Some((t, hit_pos, face))` for the earliest entry in `[0.0, 1.0]`.
/// Returns `None` if `from` is strictly inside the box or the segment misses.
pub fn aabb_clip(
    min: [f64; 3],
    max: [f64; 3],
    from: [f64; 3],
    to: [f64; 3],
) -> Option<(f64, [f64; 3], Dir)> {
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    let dz = to[2] - from[2];
    let mut best_t = 1.0_f64;
    let mut best_face: Option<Dir> = None;

    const EPS: f64 = 1.0e-7;

    // X faces
    if dx > EPS {
        check_face(
            min[0], from[0], dx, from[1], dy, from[2], dz, min[1], max[1], min[2], max[2],
            Dir::West, &mut best_t, &mut best_face,
        );
    } else if dx < -EPS {
        check_face(
            max[0], from[0], dx, from[1], dy, from[2], dz, min[1], max[1], min[2], max[2],
            Dir::East, &mut best_t, &mut best_face,
        );
    }
    // Y faces
    if dy > EPS {
        check_face(
            min[1], from[1], dy, from[0], dx, from[2], dz, min[0], max[0], min[2], max[2],
            Dir::Down, &mut best_t, &mut best_face,
        );
    } else if dy < -EPS {
        check_face(
            max[1], from[1], dy, from[0], dx, from[2], dz, min[0], max[0], min[2], max[2],
            Dir::Up, &mut best_t, &mut best_face,
        );
    }
    // Z faces
    if dz > EPS {
        check_face(
            min[2], from[2], dz, from[0], dx, from[1], dy, min[0], max[0], min[1], max[1],
            Dir::North, &mut best_t, &mut best_face,
        );
    } else if dz < -EPS {
        check_face(
            max[2], from[2], dz, from[0], dx, from[1], dy, min[0], max[0], min[1], max[1],
            Dir::South, &mut best_t, &mut best_face,
        );
    }

    best_face.map(|face| {
        let hit = [
            from[0] + best_t * dx,
            from[1] + best_t * dy,
            from[2] + best_t * dz,
        ];
        (best_t, hit, face)
    })
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn check_face(
    plane: f64,
    start_a: f64,
    delta_a: f64,
    start_b: f64,
    delta_b: f64,
    start_c: f64,
    delta_c: f64,
    min_b: f64,
    max_b: f64,
    min_c: f64,
    max_c: f64,
    face: Dir,
    best_t: &mut f64,
    best_face: &mut Option<Dir>,
) {
    let t = (plane - start_a) / delta_a;
    if t >= 0.0 && t < *best_t {
        let b = start_b + t * delta_b;
        let c = start_c + t * delta_c;
        const TOL: f64 = 1.0e-7;
        if b >= min_b - TOL && b <= max_b + TOL && c >= min_c - TOL && c <= max_c + TOL {
            *best_t = t;
            *best_face = Some(face);
        }
    }
}

/// Whether point `p` lies inside half-open `[min, max)`.
#[inline]
pub fn aabb_contains(min: [f64; 3], max: [f64; 3], p: [f64; 3]) -> bool {
    p[0] >= min[0]
        && p[0] < max[0]
        && p[1] >= min[1]
        && p[1] < max[1]
        && p[2] >= min[2]
        && p[2] < max[2]
}

/// Whether two open axis-aligned bounding boxes overlap.
#[inline]
pub fn aabb_intersects(
    a_min: [f64; 3],
    a_max: [f64; 3],
    b_min: [f64; 3],
    b_max: [f64; 3],
) -> bool {
    a_min[0] < b_max[0]
        && a_max[0] > b_min[0]
        && a_min[1] < b_max[1]
        && a_max[1] > b_min[1]
        && a_min[2] < b_max[2]
        && a_max[2] > b_min[2]
}

/// Expand an AABB outward by `d` along all three axes.
#[inline]
pub fn aabb_inflate(min: [f64; 3], max: [f64; 3], d: f64) -> ([f64; 3], [f64; 3]) {
    (
        [min[0] - d, min[1] - d, min[2] - d],
        [max[0] + d, max[1] + d, max[2] + d],
    )
}

/// Geometric center of an AABB.
#[inline]
pub fn aabb_center(min: [f64; 3], max: [f64; 3]) -> [f64; 3] {
    [
        (min[0] + max[0]) * 0.5,
        (min[1] + max[1]) * 0.5,
        (min[2] + max[2]) * 0.5,
    ]
}

/// Squared Euclidean distance between two 3D points.
#[inline]
pub fn dist_sqr(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

/// Precomputed collider shape for a `StateId` under `ClipContext.Block.COLLIDER`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BlockCollider {
    /// Non-collidable for projectiles (air, wire, torches, rails, scaffolding, etc.).
    Empty,
    /// Full unit cube `([0,0,0], [1,1,1])`.
    FullCube,
    /// Single local box `(min, max)` in `[0..1]` (or `y` up to `1.5` for walls).
    One(([f64; 3], [f64; 3])),
    /// Two local boxes (e.g. stairs).
    Two(([f64; 3], [f64; 3]), ([f64; 3], [f64; 3])),
}

/// Bitmask bit: state is `minecraft:target`.
pub const PROJ_FLAG_TARGET: u8 = 1 << 0;
/// Bitmask bit: state is toggled by `AbstractWindCharge.explode()` (`ExplosionInteraction.TRIGGER`).
pub const PROJ_FLAG_WIND_TRIGGER: u8 = 1 << 1;
/// Bitmask bit: state is in `BlockTags.BLOCKS_WIND_CHARGE_EXPLOSIONS` (`barrier`, `bedrock`).
pub const PROJ_FLAG_BLOCKS_WIND_EXPLOSION: u8 = 1 << 2;

/// Precomputed per-`StateId` projectile collision and interaction metadata.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProjectileStateMeta {
    /// Exact local collider shape(s).
    pub collider: BlockCollider,
    /// Interaction flags (`PROJ_FLAG_TARGET`, `PROJ_FLAG_WIND_TRIGGER`).
    pub flags: u8,
}

impl Default for ProjectileStateMeta {
    fn default() -> Self {
        Self {
            collider: BlockCollider::Empty,
            flags: 0,
        }
    }
}

/// Precompute flat `ProjectileStateMeta` table indexed by `StateId::raw()`.
///
/// Built once when physics tables are installed so projectile raycasts and
/// arrow embed checks never parse descriptor strings on the tick hot path.
pub fn build_collider_table(
    registry: &StateRegistry,
    solidity: &[bool],
) -> Vec<ProjectileStateMeta> {
    let len = registry.len();
    let mut table = vec![ProjectileStateMeta::default(); len];
    for (raw, meta) in table.iter_mut().enumerate().skip(1) {
        let id = StateId(raw as u16);
        let Some(desc) = registry.descriptor(id) else {
            continue;
        };
        let boxes = block_collider_boxes(id, registry, solidity);
        let collider = match boxes.as_slice() {
            [] => BlockCollider::Empty,
            [(min, max)]
                if *min == [0.0, 0.0, 0.0] && *max == [1.0, 1.0, 1.0] =>
            {
                BlockCollider::FullCube
            }
            [a] => BlockCollider::One(*a),
            [a, b, ..] => BlockCollider::Two(*a, *b),
        };
        let name = crate::state::block_name(desc);
        let mut flags = 0u8;
        if name == "minecraft:target" {
            flags |= PROJ_FLAG_TARGET;
        }
        if matches!(name, "minecraft:barrier" | "minecraft:bedrock") {
            flags |= PROJ_FLAG_BLOCKS_WIND_EXPLOSION;
        }
        // `onExplosionHit`: levers always, lit candles (extinguished), buttons
        // unless pressed, and doors, trapdoors and gates only while unpowered
        // (doors by their lower half).
        let unpowered = !desc.contains("powered=true");
        if name == "minecraft:lever"
            || ((name == "minecraft:candle" || name.ends_with("_candle"))
                && desc.contains("lit=true"))
            || (unpowered
                && (name.ends_with("_button")
                    || name.ends_with("_fence_gate")
                    || (name.ends_with("_trapdoor") && name != "minecraft:iron_trapdoor")
                    || (name.ends_with("_door")
                        && name != "minecraft:iron_door"
                        && !desc.contains("half=upper"))))
        {
            flags |= PROJ_FLAG_WIND_TRIGGER;
        }
        *meta = ProjectileStateMeta { collider, flags };
    }
    table
}

/// Exact Vanilla `ServerExplosion.calculateExplodedPositions()` for wind charge
/// `ExplosionInteraction.TRIGGER` using `SimpleExplosionDamageCalculator`:
///
/// Only blocks in `BlockTags.BLOCKS_WIND_CHARGE_EXPLOSIONS` (`barrier`,
/// `bedrock`) return a blast resistance (`3600000.0F`); all other blocks return
/// `Optional.empty()` so rays step through them with only the `0.22500001F`
/// per-step decay (`0.3` blocks per step), collecting every cell whose state
/// carries `PROJ_FLAG_WIND_TRIGGER`.
pub fn wind_trigger_set(
    world: &World,
    colliders: &[ProjectileStateMeta],
    center: [f64; 3],
    radius: f32,
    mut roll: impl FnMut() -> f32,
) -> smallvec::SmallVec<[Pos; 16]> {
    let mut triggered: smallvec::SmallVec<[Pos; 16]> = smallvec::SmallVec::new();
    let bounds = world.bounds();
    for jx in 0..16 {
        for jy in 0..16 {
            for jz in 0..16 {
                if jx != 0 && jx != 15 && jy != 0 && jy != 15 && jz != 0 && jz != 15 {
                    continue;
                }
                let dir = [
                    f64::from(jx) / 15.0 * 2.0 - 1.0,
                    f64::from(jy) / 15.0 * 2.0 - 1.0,
                    f64::from(jz) / 15.0 * 2.0 - 1.0,
                ];
                let norm = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
                let dir = [dir[0] / norm, dir[1] / norm, dir[2] / norm];
                let mut intensity = radius * (0.7 + roll() * 0.6);
                let mut point = center;
                while intensity > 0.0 {
                    let cell = Pos::new(
                        point[0].floor() as i32,
                        point[1].floor() as i32,
                        point[2].floor() as i32,
                    );
                    if bounds.contains(cell) {
                        let st = world.get(cell);
                        if st != StateId::AIR {
                            if let Some(meta) = colliders.get(st.raw() as usize) {
                                if meta.flags & PROJ_FLAG_BLOCKS_WIND_EXPLOSION != 0 {
                                    intensity -= (3_600_000.0 + 0.3) * 0.3;
                                }
                                if intensity > 0.0
                                    && (meta.flags & PROJ_FLAG_WIND_TRIGGER != 0)
                                    && !triggered.contains(&cell)
                                {
                                    triggered.push(cell);
                                }
                            }
                        }
                    }
                    point[0] += dir[0] * 0.3;
                    point[1] += dir[1] * 0.3;
                    point[2] += dir[2] * 0.3;
                    intensity -= 0.225_000_01;
                }
            }
        }
    }
    triggered.sort_unstable_by_key(|p| (p.y, p.z, p.x));
    triggered
}

/// Check whether `point` is inside a block's precomputed collider at `cell`.
#[inline]
pub fn point_inside_collider(
    colliders: &[ProjectileStateMeta],
    state: StateId,
    cell: Pos,
    point: [f64; 3],
) -> bool {
    if state == StateId::AIR {
        return false;
    }
    let Some(meta) = colliders.get(state.raw() as usize) else {
        return false;
    };
    let lx = point[0] - f64::from(cell.x);
    let ly = point[1] - f64::from(cell.y);
    let lz = point[2] - f64::from(cell.z);
    let local = [lx, ly, lz];
    match meta.collider {
        BlockCollider::Empty => false,
        BlockCollider::FullCube => {
            (0.0..1.0).contains(&lx) && (0.0..1.0).contains(&ly) && (0.0..1.0).contains(&lz)
        }
        BlockCollider::One((bmin, bmax)) => aabb_contains(bmin, bmax, local),
        BlockCollider::Two((a_min, a_max), (b_min, b_max)) => {
            aabb_contains(a_min, a_max, local) || aabb_contains(b_min, b_max, local)
        }
    }
}

/// Check whether `aabb` has no block collision in `world` (`Level.noCollision(AABB)`)
/// using the precomputed `StateId` collider table.
pub fn no_block_collision_fast(
    world: &World,
    colliders: &[ProjectileStateMeta],
    min: [f64; 3],
    max: [f64; 3],
) -> bool {
    if !min.iter().all(|v| v.is_finite()) || !max.iter().all(|v| v.is_finite()) {
        return true;
    }
    let x0 = (min[0] - 1.0e-7).floor() as i32;
    let x1 = (max[0] + 1.0e-7).floor() as i32;
    let y0 = ((min[1] - 1.0e-7).floor() as i32).saturating_sub(1);
    let y1 = (max[1] + 1.0e-7).floor() as i32;
    let z0 = (min[2] - 1.0e-7).floor() as i32;
    let z1 = (max[2] + 1.0e-7).floor() as i32;
    // Guard against huge hostile AABBs spinning indefinitely.
    if (x1 as i64 - x0 as i64) > 256
        || (y1 as i64 - y0 as i64) > 256
        || (z1 as i64 - z0 as i64) > 256
    {
        return true;
    }
    for y in y0..=y1 {
        let fy = f64::from(y);
        for z in z0..=z1 {
            let fz = f64::from(z);
            for x in x0..=x1 {
                let state = world.get(Pos::new(x, y, z));
                if state == StateId::AIR {
                    continue;
                }
                let Some(meta) = colliders.get(state.raw() as usize) else {
                    continue;
                };
                let fx = f64::from(x);
                match meta.collider {
                    BlockCollider::Empty => {}
                    BlockCollider::FullCube => {
                        if aabb_intersects(min, max, [fx, fy, fz], [fx + 1.0, fy + 1.0, fz + 1.0]) {
                            return false;
                        }
                    }
                    BlockCollider::One((bmin, bmax)) => {
                        let wmin = [bmin[0] + fx, bmin[1] + fy, bmin[2] + fz];
                        let wmax = [bmax[0] + fx, bmax[1] + fy, bmax[2] + fz];
                        if aabb_intersects(min, max, wmin, wmax) {
                            return false;
                        }
                    }
                    BlockCollider::Two((a_min, a_max), (b_min, b_max)) => {
                        let wmin_a = [a_min[0] + fx, a_min[1] + fy, a_min[2] + fz];
                        let wmax_a = [a_max[0] + fx, a_max[1] + fy, a_max[2] + fz];
                        if aabb_intersects(min, max, wmin_a, wmax_a) {
                            return false;
                        }
                        let wmin_b = [b_min[0] + fx, b_min[1] + fy, b_min[2] + fz];
                        let wmax_b = [b_max[0] + fx, b_max[1] + fy, b_max[2] + fz];
                        if aabb_intersects(min, max, wmin_b, wmax_b) {
                            return false;
                        }
                    }
                }
            }
        }
    }
    true
}

/// The part of `within` (a range of the segment's own 0..1) where it lies
/// between `lo` and `hi` on `axis`. Empty ranges come back reversed.
fn segment_within(
    from: [f64; 3],
    to: [f64; 3],
    axis: usize,
    lo: f64,
    hi: f64,
    within: (f64, f64),
) -> (f64, f64) {
    let delta = to[axis] - from[axis];
    if delta == 0.0 {
        return within;
    }
    let (a, b) = ((lo - from[axis]) / delta, (hi - from[axis]) / delta);
    (within.0.max(a.min(b)), within.1.min(a.max(b)))
}

/// The cells of `limit` that part of the segment comes near on `axis`, with a
/// cell to spare on either side for rounding.
fn cells_along(
    from: [f64; 3],
    to: [f64; 3],
    axis: usize,
    part: (f64, f64),
    limit: (i32, i32),
) -> (i32, i32) {
    let delta = to[axis] - from[axis];
    let (a, b) = (from[axis] + delta * part.0, from[axis] + delta * part.1);
    (
        (a.min(b).floor() as i32).saturating_sub(1).max(limit.0),
        (a.max(b).floor() as i32).saturating_add(1).min(limit.1),
    )
}

/// Fast zero-allocation block raycast using precomputed `StateId` colliders.
pub fn clip_blocks_fast(
    world: &World,
    colliders: &[ProjectileStateMeta],
    from: [f64; 3],
    to: [f64; 3],
) -> Option<BlockRayHit> {
    // Nothing solid lies outside the world, so a step of any length searches
    // at most the world — and only the cells the segment comes near.
    let bounds = world.bounds();
    let reach = |axis: usize, lo: i32, hi: i32, below: i32| {
        let min = from[axis].min(to[axis]).floor() as i32;
        let max = from[axis].max(to[axis]).floor() as i32;
        (min.saturating_sub(below).max(lo), max.min(hi))
    };
    let (min_x, max_x) = reach(0, bounds.min.x, bounds.max.x, 0);
    let (min_y, max_y) = reach(1, bounds.min.y, bounds.max.y, 1);
    let (min_z, max_z) = reach(2, bounds.min.z, bounds.max.z, 0);

    let mut best: Option<BlockRayHit> = None;

    for y in min_y..=max_y {
        let fy = f64::from(y);
        // A box can stand half a block out of its cell.
        let in_layer = segment_within(from, to, 1, fy, fy + 2.0, (0.0, 1.0));
        let (z0, z1) = cells_along(from, to, 2, in_layer, (min_z, max_z));
        for z in z0..=z1 {
            let fz = f64::from(z);
            let in_row = segment_within(from, to, 2, fz, fz + 1.0, in_layer);
            let (x0, x1) = cells_along(from, to, 0, in_row, (min_x, max_x));
            for x in x0..=x1 {
                let cell = Pos::new(x, y, z);
                let state = world.get(cell);
                if state == StateId::AIR {
                    continue;
                }
                let Some(meta) = colliders.get(state.raw() as usize) else {
                    continue;
                };
                let fx = f64::from(x);
                match meta.collider {
                    BlockCollider::Empty => {}
                    BlockCollider::FullCube => {
                        if let Some((t, hit_loc, face)) =
                            aabb_clip([fx, fy, fz], [fx + 1.0, fy + 1.0, fz + 1.0], from, to)
                        {
                            if best.is_none_or(|b| t < b.t) {
                                best = Some(BlockRayHit {
                                    block_pos: cell,
                                    hit_loc,
                                    face,
                                    t,
                                });
                            }
                        }
                    }
                    BlockCollider::One((bmin, bmax)) => {
                        let wmin = [bmin[0] + fx, bmin[1] + fy, bmin[2] + fz];
                        let wmax = [bmax[0] + fx, bmax[1] + fy, bmax[2] + fz];
                        if let Some((t, hit_loc, face)) = aabb_clip(wmin, wmax, from, to) {
                            if best.is_none_or(|b| t < b.t) {
                                best = Some(BlockRayHit {
                                    block_pos: cell,
                                    hit_loc,
                                    face,
                                    t,
                                });
                            }
                        }
                    }
                    BlockCollider::Two((a_min, a_max), (b_min, b_max)) => {
                        for (bmin, bmax) in [(a_min, a_max), (b_min, b_max)] {
                            let wmin = [bmin[0] + fx, bmin[1] + fy, bmin[2] + fz];
                            let wmax = [bmax[0] + fx, bmax[1] + fy, bmax[2] + fz];
                            if let Some((t, hit_loc, face)) = aabb_clip(wmin, wmax, from, to) {
                                if best.is_none_or(|b| t < b.t) {
                                    best = Some(BlockRayHit {
                                        block_pos: cell,
                                        hit_loc,
                                        face,
                                        t,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    best
}

/// Fast zero-allocation `ProjectileUtil.getManyEntityHitResult` using precomputed colliders.
#[allow(clippy::too_many_arguments)]
pub fn clip_entity_with_margin_fast(
    world: &World,
    colliders: &[ProjectileStateMeta],
    target_min: [f64; 3],
    target_max: [f64; 3],
    start: [f64; 3],
    end: [f64; 3],
    margin: f64,
    include_inside: bool,
    snap_to_hitbox: bool,
) -> Option<[f64; 3]> {
    if include_inside && aabb_contains(target_min, target_max, start) {
        return Some(start);
    }
    if let Some((_, hit, _)) = aabb_clip(target_min, target_max, start, end) {
        return Some(hit);
    }
    if margin <= 0.0 {
        return None;
    }
    let (imin, imax) = aabb_inflate(target_min, target_max, margin);
    let clip_pos = if aabb_contains(imin, imax, start) {
        start
    } else {
        aabb_clip(imin, imax, start, end)?.1
    };
    let mut center = aabb_center(target_min, target_max);
    if let Some(block_hit) = clip_blocks_fast(world, colliders, clip_pos, center) {
        center = block_hit.hit_loc;
    }
    if aabb_contains(target_min, target_max, clip_pos) {
        return Some(clip_pos);
    }
    let (_, snapped, _) = aabb_clip(target_min, target_max, clip_pos, center)?;
    Some(if snap_to_hitbox { snapped } else { clip_pos })
}

/// Local collision boxes (`0..1`) for a block state under `ClipContext.Block.COLLIDER`.
pub fn block_collider_boxes(
    state: StateId,
    registry: &StateRegistry,
    solidity: &[bool],
) -> smallvec::SmallVec<[([f64; 3], [f64; 3]); 2]> {
    let mut out = smallvec::SmallVec::new();
    if state == StateId::AIR {
        return out;
    }
    let Some(desc) = registry.descriptor(state) else {
        return out;
    };
    let d = crate::vanilla::Descriptor::parse(desc);
    let name = d.name.as_str();

    // Non-collidable blocks for projectiles.
    if matches!(
        name,
        "minecraft:air"
            | "minecraft:cave_air"
            | "minecraft:void_air"
            | "minecraft:water"
            | "minecraft:lava"
            | "minecraft:bubble_column"
            | "minecraft:redstone_wire"
            | "minecraft:redstone_torch"
            | "minecraft:redstone_wall_torch"
            | "minecraft:torch"
            | "minecraft:wall_torch"
            | "minecraft:soul_torch"
            | "minecraft:soul_wall_torch"
            | "minecraft:lever"
            | "minecraft:tripwire"
            | "minecraft:tripwire_hook"
            | "minecraft:rail"
            | "minecraft:powered_rail"
            | "minecraft:detector_rail"
            | "minecraft:activator_rail"
            | "minecraft:scaffolding"
            | "minecraft:cobweb"
            | "minecraft:light"
    ) || name.ends_with("_button")
        || name.ends_with("_pressure_plate")
        || name.ends_with("_sign")
        || name.ends_with("_banner")
    {
        return out;
    }

    // Trapdoors (exact vanilla 3/16 thickness).
    if name.ends_with("_trapdoor") {
        let open = d.get("open") == Some("true");
        let bx = if open {
            match d.get("facing") {
                Some("north") => ([0.0, 0.0, 13.0 / 16.0], [1.0, 1.0, 1.0]),
                Some("south") => ([0.0, 0.0, 0.0], [1.0, 1.0, 3.0 / 16.0]),
                Some("west") => ([13.0 / 16.0, 0.0, 0.0], [1.0, 1.0, 1.0]),
                Some("east") => ([0.0, 0.0, 0.0], [3.0 / 16.0, 1.0, 1.0]),
                _ => ([0.0, 0.0, 13.0 / 16.0], [1.0, 1.0, 1.0]),
            }
        } else if d.get("half") == Some("top") {
            ([0.0, 13.0 / 16.0, 0.0], [1.0, 1.0, 1.0])
        } else {
            ([0.0, 0.0, 0.0], [1.0, 3.0 / 16.0, 1.0])
        };
        out.push(bx);
        return out;
    }

    // Doors (`DoorBlock.getShape`: exact vanilla 3/16 hinged slab).
    if name.ends_with("_door") {
        const SOUTH_AABB: ([f64; 3], [f64; 3]) = ([0.0, 0.0, 0.0], [1.0, 1.0, 3.0 / 16.0]);
        const NORTH_AABB: ([f64; 3], [f64; 3]) = ([0.0, 0.0, 13.0 / 16.0], [1.0, 1.0, 1.0]);
        const WEST_AABB: ([f64; 3], [f64; 3]) = ([13.0 / 16.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
        const EAST_AABB: ([f64; 3], [f64; 3]) = ([0.0, 0.0, 0.0], [3.0 / 16.0, 1.0, 1.0]);
        let closed = d.get("open") != Some("true");
        let hinge_right = d.get("hinge") == Some("right");
        let bx = match d.get("facing") {
            Some("south") => {
                if closed {
                    SOUTH_AABB
                } else if hinge_right {
                    EAST_AABB
                } else {
                    WEST_AABB
                }
            }
            Some("west") => {
                if closed {
                    WEST_AABB
                } else if hinge_right {
                    SOUTH_AABB
                } else {
                    NORTH_AABB
                }
            }
            Some("east") => {
                if closed {
                    EAST_AABB
                } else if hinge_right {
                    NORTH_AABB
                } else {
                    SOUTH_AABB
                }
            }
            _ => {
                if closed {
                    NORTH_AABB
                } else if hinge_right {
                    WEST_AABB
                } else {
                    EAST_AABB
                }
            }
        };
        out.push(bx);
        return out;
    }

    // Candles (`CandleBlock`: exact vanilla 6/16-tall cluster shapes).
    if name == "minecraft:candle" || name.ends_with("_candle") {
        let candles = d.get("candles").and_then(|v| v.parse::<u8>().ok()).unwrap_or(1);
        let bx = match candles {
            1 => ([7.0 / 16.0, 0.0, 7.0 / 16.0], [9.0 / 16.0, 6.0 / 16.0, 9.0 / 16.0]),
            2 => ([5.0 / 16.0, 0.0, 6.0 / 16.0], [11.0 / 16.0, 6.0 / 16.0, 9.0 / 16.0]),
            3 => ([5.0 / 16.0, 0.0, 6.0 / 16.0], [10.0 / 16.0, 6.0 / 16.0, 11.0 / 16.0]),
            _ => ([5.0 / 16.0, 0.0, 5.0 / 16.0], [11.0 / 16.0, 6.0 / 16.0, 10.0 / 16.0]),
        };
        out.push(bx);
        return out;
    }

    // Diodes (2/16 slab).
    if matches!(name, "minecraft:repeater" | "minecraft:comparator") {
        out.push(([0.0, 0.0, 0.0], [1.0, 0.125, 1.0]));
        return out;
    }

    // Walls (post + side connections, 1.5 blocks tall for collision).
    if name.ends_with("_wall") {
        let mut min_x: f64 = 0.25;
        let mut max_x: f64 = 0.75;
        let mut min_z: f64 = 0.25;
        let mut max_z: f64 = 0.75;
        if d.get("west").is_some_and(|v| v != "none") {
            min_x = 0.0;
        }
        if d.get("east").is_some_and(|v| v != "none") {
            max_x = 1.0;
        }
        if d.get("north").is_some_and(|v| v != "none") {
            min_z = 0.0;
        }
        if d.get("south").is_some_and(|v| v != "none") {
            max_z = 1.0;
        }
        out.push(([min_x, 0.0, min_z], [max_x, 1.5, max_z]));
        return out;
    }

    // Slabs.
    if name.ends_with("_slab") {
        let bx = match d.get("type") {
            Some("top") => ([0.0, 0.5, 0.0], [1.0, 1.0, 1.0]),
            Some("double") => ([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]),
            _ => ([0.0, 0.0, 0.0], [1.0, 0.5, 1.0]),
        };
        out.push(bx);
        return out;
    }

    // Stairs (base slab + top step).
    if name.ends_with("_stairs") {
        let top = d.get("half") == Some("top");
        if top {
            out.push(([0.0, 0.5, 0.0], [1.0, 1.0, 1.0]));
        } else {
            out.push(([0.0, 0.0, 0.0], [1.0, 0.5, 1.0]));
        }
        let (y0, y1) = if top { (0.0, 0.5) } else { (0.5, 1.0) };
        let step = match d.get("facing") {
            Some("north") => ([0.0, y0, 0.0], [1.0, y1, 0.5]),
            Some("south") => ([0.0, y0, 0.5], [1.0, y1, 1.0]),
            Some("west") => ([0.0, y0, 0.0], [0.5, y1, 1.0]),
            Some("east") => ([0.5, y0, 0.0], [1.0, y1, 1.0]),
            _ => ([0.0, y0, 0.0], [1.0, y1, 0.5]),
        };
        out.push(step);
        return out;
    }

    // Player head / skulls (floor 8×8×8 centered).
    if name.ends_with("_head") || name.ends_with("_skull") {
        out.push(([0.25, 0.0, 0.25], [0.75, 0.5, 0.75]));
        return out;
    }

    // Sea pickles (small floor cluster).
    if name == "minecraft:sea_pickle" {
        let pickles = d.get("pickles").and_then(|v| v.parse::<u8>().ok()).unwrap_or(1);
        let bx = match pickles {
            1 => ([6.0 / 16.0, 0.0, 6.0 / 16.0], [10.0 / 16.0, 6.0 / 16.0, 10.0 / 16.0]),
            2 => ([3.0 / 16.0, 0.0, 3.0 / 16.0], [13.0 / 16.0, 6.0 / 16.0, 13.0 / 16.0]),
            3 => ([2.0 / 16.0, 0.0, 2.0 / 16.0], [14.0 / 16.0, 6.0 / 16.0, 14.0 / 16.0]),
            _ => ([2.0 / 16.0, 0.0, 2.0 / 16.0], [14.0 / 16.0, 7.0 / 16.0, 14.0 / 16.0]),
        };
        out.push(bx);
        return out;
    }

    // Grindstone (approximate vanilla wheel bounding box).
    if name == "minecraft:grindstone" {
        let bx = match (d.get("face"), d.get("facing")) {
            (Some("wall"), Some("south")) => ([0.25, 0.125, 0.0], [0.75, 0.875, 0.75]),
            (Some("wall"), Some("north")) => ([0.25, 0.125, 0.25], [0.75, 0.875, 1.0]),
            (Some("wall"), Some("east")) => ([0.0, 0.125, 0.25], [0.75, 0.875, 0.75]),
            (Some("wall"), Some("west")) => ([0.25, 0.125, 0.25], [1.0, 0.875, 0.75]),
            _ => ([0.25, 0.0, 0.25], [0.75, 1.0, 0.75]),
        };
        out.push(bx);
        return out;
    }

    // Soul sand (14/16).
    if name == "minecraft:soul_sand" {
        out.push(([0.0, 0.0, 0.0], [1.0, 14.0 / 16.0, 1.0]));
        return out;
    }

    // Honey block (14/16 horizontal inset, 15/16 tall).
    if name == "minecraft:honey_block" {
        out.push((
            [1.0 / 16.0, 0.0, 1.0 / 16.0],
            [15.0 / 16.0, 15.0 / 16.0, 15.0 / 16.0],
        ));
        return out;
    }

    // Bell (`BellBlock.getVoxelShape`).
    if name == "minecraft:bell" {
        let bx = match (d.get("attachment"), d.get("facing")) {
            (Some("floor"), Some("north" | "south")) => {
                ([0.0, 0.0, 4.0 / 16.0], [1.0, 1.0, 12.0 / 16.0])
            }
            (Some("floor"), _) => ([4.0 / 16.0, 0.0, 0.0], [12.0 / 16.0, 1.0, 1.0]),
            (Some("ceiling"), _) => (
                [4.0 / 16.0, 4.0 / 16.0, 4.0 / 16.0],
                [12.0 / 16.0, 1.0, 12.0 / 16.0],
            ),
            (Some("single_wall"), Some("north")) => (
                [4.0 / 16.0, 4.0 / 16.0, 0.0],
                [12.0 / 16.0, 15.0 / 16.0, 13.0 / 16.0],
            ),
            (Some("single_wall"), Some("south")) => (
                [4.0 / 16.0, 4.0 / 16.0, 3.0 / 16.0],
                [12.0 / 16.0, 15.0 / 16.0, 1.0],
            ),
            (Some("single_wall"), Some("east")) => (
                [3.0 / 16.0, 4.0 / 16.0, 4.0 / 16.0],
                [1.0, 15.0 / 16.0, 12.0 / 16.0],
            ),
            (Some("single_wall"), Some("west")) => (
                [0.0, 4.0 / 16.0, 4.0 / 16.0],
                [13.0 / 16.0, 15.0 / 16.0, 12.0 / 16.0],
            ),
            (_, Some("north" | "south")) => (
                [4.0 / 16.0, 4.0 / 16.0, 0.0],
                [12.0 / 16.0, 15.0 / 16.0, 1.0],
            ),
            _ => (
                [0.0, 4.0 / 16.0, 4.0 / 16.0],
                [1.0, 15.0 / 16.0, 12.0 / 16.0],
            ),
        };
        out.push(bx);
        return out;
    }

    // Carpets (1/16).
    if name.ends_with("_carpet") {
        out.push(([0.0, 0.0, 0.0], [1.0, 1.0 / 16.0, 1.0]));
        return out;
    }

    // Default: full cube if solid in physics table or blockpedia.
    if solidity.get(state.raw() as usize).copied().unwrap_or(false)
        || crate::vanilla::is_collision_full_cube(desc)
    {
        out.push(([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]));
    }
    out
}

/// Check whether `aabb` has no block collision in `world` (`Level.noCollision(AABB)`).
pub fn no_block_collision(
    world: &World,
    registry: &StateRegistry,
    solidity: &[bool],
    min: [f64; 3],
    max: [f64; 3],
) -> bool {
    let x0 = (min[0] - 1.0e-7).floor() as i32;
    let x1 = (max[0] + 1.0e-7).floor() as i32;
    let y0 = (min[1] - 1.0e-7).floor() as i32 - 1; // walls can protrude 0.5 above their cell
    let y1 = (max[1] + 1.0e-7).floor() as i32;
    let z0 = (min[2] - 1.0e-7).floor() as i32;
    let z1 = (max[2] + 1.0e-7).floor() as i32;
    for y in y0..=y1 {
        for z in z0..=z1 {
            for x in x0..=x1 {
                let cell = Pos::new(x, y, z);
                let state = world.get(cell);
                if state == StateId::AIR {
                    continue;
                }
                for (bmin, bmax) in block_collider_boxes(state, registry, solidity) {
                    let wmin = [bmin[0] + f64::from(x), bmin[1] + f64::from(y), bmin[2] + f64::from(z)];
                    let wmax = [bmax[0] + f64::from(x), bmax[1] + f64::from(y), bmax[2] + f64::from(z)];
                    if aabb_intersects(min, max, wmin, wmax) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

/// Raycast `[from, to]` against block collision shapes (`Level.clip` with `COLLIDER`).
pub fn clip_blocks(
    world: &World,
    registry: &StateRegistry,
    solidity: &[bool],
    from: [f64; 3],
    to: [f64; 3],
) -> Option<BlockRayHit> {
    let bounds = world.bounds();
    let min_x = (from[0].min(to[0]).floor() as i32).max(bounds.min.x);
    let max_x = (from[0].max(to[0]).floor() as i32).min(bounds.max.x);
    let min_y = (from[1].min(to[1]).floor() as i32).saturating_sub(1).max(bounds.min.y);
    let max_y = (from[1].max(to[1]).floor() as i32).min(bounds.max.y);
    let min_z = (from[2].min(to[2]).floor() as i32).max(bounds.min.z);
    let max_z = (from[2].max(to[2]).floor() as i32).min(bounds.max.z);

    let mut best: Option<BlockRayHit> = None;

    for y in min_y..=max_y {
        for z in min_z..=max_z {
            for x in min_x..=max_x {
                let cell = Pos::new(x, y, z);
                let state = world.get(cell);
                if state == StateId::AIR {
                    continue;
                }
                for (bmin, bmax) in block_collider_boxes(state, registry, solidity) {
                    let wmin = [bmin[0] + f64::from(x), bmin[1] + f64::from(y), bmin[2] + f64::from(z)];
                    let wmax = [bmax[0] + f64::from(x), bmax[1] + f64::from(y), bmax[2] + f64::from(z)];
                    if let Some((t, hit_loc, face)) = aabb_clip(wmin, wmax, from, to) {
                        if best.is_none_or(|b| t < b.t) {
                            best = Some(BlockRayHit {
                                block_pos: cell,
                                hit_loc,
                                face,
                                t,
                            });
                        }
                    }
                }
            }
        }
    }
    best
}

/// Exact `ProjectileUtil.getManyEntityHitResult` against a single target AABB
/// with margin snapping and block occlusion check (MC 26.2/26.3).
///
/// Returns `Some(hit_location)` if `[start, end]` hits `target_box` directly or
/// via its `margin`-inflated shell (with unobstructed line of sight from shell
/// hit to box center).
#[allow(clippy::too_many_arguments)]
pub fn clip_entity_with_margin(
    world: &World,
    registry: &StateRegistry,
    solidity: &[bool],
    target_min: [f64; 3],
    target_max: [f64; 3],
    start: [f64; 3],
    end: [f64; 3],
    margin: f64,
    include_inside: bool,
    snap_to_hitbox: bool,
) -> Option<[f64; 3]> {
    if include_inside && aabb_contains(target_min, target_max, start) {
        return Some(start);
    }
    if let Some((_, hit, _)) = aabb_clip(target_min, target_max, start, end) {
        return Some(hit);
    }
    if margin <= 0.0 {
        return None;
    }
    let (imin, imax) = aabb_inflate(target_min, target_max, margin);
    let clip_pos = if aabb_contains(imin, imax, start) {
        start
    } else {
        aabb_clip(imin, imax, start, end)?.1
    };
    let mut center = aabb_center(target_min, target_max);
    if let Some(block_hit) = clip_blocks(world, registry, solidity, clip_pos, center) {
        center = block_hit.hit_loc;
    }
    if aabb_contains(target_min, target_max, clip_pos) {
        return Some(clip_pos);
    }
    let (_, snapped, _) = aabb_clip(target_min, target_max, clip_pos, center)?;
    Some(if snap_to_hitbox { snapped } else { clip_pos })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vanilla_view_vector_cardinal_directions() {
        let south = vanilla_view_vector(0.0, 0.0);
        assert!(south[0].abs() < 1e-4 && south[1].abs() < 1e-4 && (south[2] - 1.0).abs() < 1e-4);

        let north = vanilla_view_vector(0.0, 180.0);
        assert!(north[0].abs() < 1e-4 && north[1].abs() < 1e-4 && (north[2] + 1.0).abs() < 1e-4);

        let west = vanilla_view_vector(0.0, 90.0);
        assert!((west[0] + 1.0).abs() < 1e-4 && west[1].abs() < 1e-4 && west[2].abs() < 1e-4);

        let east = vanilla_view_vector(0.0, -90.0);
        assert!((east[0] - 1.0).abs() < 1e-4 && east[1].abs() < 1e-4 && east[2].abs() < 1e-4);

        let up = vanilla_view_vector(-90.0, 0.0);
        assert!(up[0].abs() < 1e-4 && (up[1] - 1.0).abs() < 1e-4 && up[2].abs() < 1e-4);

        let down = vanilla_view_vector(90.0, 0.0);
        assert!(down[0].abs() < 1e-4 && (down[1] + 1.0).abs() < 1e-4 && down[2].abs() < 1e-4);
    }

    #[test]
    fn target_block_redstone_strength_bullseye_and_edge() {
        assert_eq!(target_redstone_strength([5.5, 3.5, 2.0], Dir::South), 15);
        assert_eq!(target_redstone_strength([5.01, 3.5, 2.0], Dir::South), 1);
        assert_eq!(target_redstone_strength([5.5, 3.99, 2.0], Dir::South), 1);
        assert_eq!(target_redstone_strength([5.25, 3.5, 2.0], Dir::South), 8);
    }

    #[test]
    fn projectile_margin_ramps_from_tick_2_to_0_3() {
        assert_eq!(compute_projectile_margin(0), 0.0);
        assert_eq!(compute_projectile_margin(2), 0.0);
        assert!((compute_projectile_margin(5) - 0.15).abs() < 1e-6);
        assert!((compute_projectile_margin(8) - f64::from(0.3_f32)).abs() < 1e-7);
        assert!((compute_projectile_margin(100) - f64::from(0.3_f32)).abs() < 1e-7);
    }

    #[test]
    fn wind_charge_hitbox_has_exact_downward_0_15_offset() {
        let wc = WindChargeState {
            id: 1,
            kind: "minecraft:breeze_wind_charge".into(),
            pos: [1.0, 5.0, 2.0],
            vel: [0.0; 3],
            acceleration_power: 0.0,
            owner: None,
            shooter_entity_id: None,
            tick_count: 0,
            deflected: false,
            removed: false,
        };
        let (min, max) = wc.aabb();
        assert_eq!(min[1], 5.0 - f64::from(0.15_f32));
        assert_eq!(max[1], 5.0 - f64::from(0.15_f32) + f64::from(0.3125_f32));
        assert_eq!(max[0] - min[0], f64::from(0.3125_f32));
    }

    #[test]
    fn door_honey_and_candle_colliders_and_wind_flags() {
        let mut reg = StateRegistry::new();
        let door_closed = reg
            .intern("minecraft:oak_door[facing=east,half=upper,hinge=left,open=false,powered=false]")
            .unwrap();
        let door_open = reg
            .intern("minecraft:oak_door[facing=east,half=upper,hinge=left,open=true,powered=true]")
            .unwrap();
        let honey = reg.intern("minecraft:honey_block").unwrap();
        let candle_lit = reg
            .intern("minecraft:candle[candles=4,lit=true,waterlogged=false]")
            .unwrap();
        let candle_unlit = reg
            .intern("minecraft:candle[candles=4,lit=false,waterlogged=false]")
            .unwrap();
        let solidity = vec![false; reg.len()];
        let table = build_collider_table(&reg, &solidity);

        assert_eq!(
            table[door_closed.raw() as usize].collider,
            BlockCollider::One(([0.0, 0.0, 0.0], [3.0 / 16.0, 1.0, 1.0]))
        );
        assert_eq!(
            table[door_open.raw() as usize].collider,
            BlockCollider::One(([0.0, 0.0, 0.0], [1.0, 1.0, 3.0 / 16.0]))
        );
        assert_eq!(
            table[honey.raw() as usize].collider,
            BlockCollider::One((
                [1.0 / 16.0, 0.0, 1.0 / 16.0],
                [15.0 / 16.0, 15.0 / 16.0, 15.0 / 16.0],
            ))
        );
        assert_eq!(
            table[candle_lit.raw() as usize].collider,
            BlockCollider::One((
                [5.0 / 16.0, 0.0, 5.0 / 16.0],
                [11.0 / 16.0, 6.0 / 16.0, 10.0 / 16.0],
            ))
        );
        assert_ne!(table[candle_lit.raw() as usize].flags & PROJ_FLAG_WIND_TRIGGER, 0);
        assert_eq!(table[candle_unlit.raw() as usize].flags & PROJ_FLAG_WIND_TRIGGER, 0);
    }

    #[test]
    fn swept_arrow_segment_intersects_intermediate_tripwire() {
        let wire_min = [7.0, 1.0 + 1.0 / 16.0, 3.0];
        let wire_max = [8.0, 1.0 + 2.5 / 16.0, 4.0];
        assert!(arrow_segment_intersects_box(
            [6.378, 1.09, 3.5],
            [8.534, 1.039, 3.5],
            wire_min,
            wire_max,
        ));
        assert!(!arrow_segment_intersects_box(
            [6.378, 2.5, 3.5],
            [8.534, 2.5, 3.5],
            wire_min,
            wire_max,
        ));
    }
}
