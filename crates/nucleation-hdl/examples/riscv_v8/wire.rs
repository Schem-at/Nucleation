//! Board-level 3D redstone routing wrapper around [`nucleation_hdl::routing::BoardRouter`]
//! for the v8 3-stage pipelined RV32IM Carry-Cancel processor.
#![allow(dead_code)]

use nucleation_hdl::{
    hardware::Point,
    routing::{self, BoardPlanner, BoardRouter, Dir, TimingBudget, TowerEndpoints},
    HdlError, Tile,
};

#[allow(unused_imports)]
pub use routing::{mirror, push_stair, FLOOR, GLASS, GLOWSTONE, SOLID, TARGET};

pub type WiringResult<T = ()> = Result<T, HdlError>;

pub fn err(msg: impl Into<String>) -> HdlError {
    HdlError::Layout(msg.into())
}

/// Thin wrapper around [`BoardRouter`] keeping direct `.0` access to [`Tile`]
/// alongside integrated [`TimingBudget`] (`.1`) and [`BoardPlanner`] (`.2`).
pub struct Board(pub Tile, pub TimingBudget, pub BoardPlanner);

impl Board {
    pub fn new() -> Self {
        Self(Tile::default(), TimingBudget::new(), BoardPlanner::new())
    }

    fn with_router<R>(&mut self, f: impl FnOnce(&mut BoardRouter) -> R) -> R {
        let mut r = BoardRouter {
            tile: std::mem::take(&mut self.0),
            timing: std::mem::take(&mut self.1),
            planner: std::mem::take(&mut self.2),
        };
        let out = f(&mut r);
        self.0 = r.tile;
        self.1 = r.timing;
        self.2 = r.planner;
        out
    }

    pub fn place(&mut self, instance: &str, child: &Tile, offset: Point) -> WiringResult {
        self.with_router(|r| r.place(instance, child, offset))
    }

    pub fn put(&mut self, p: Point, b: &str) -> WiringResult {
        self.with_router(|r| r.put(p, b))
    }

    pub fn on(&mut self, p: Point, b: &str) -> WiringResult {
        self.with_router(|r| r.on(p, b))
    }

    pub fn on_solid(&mut self, p: Point, b: &str) -> WiringResult {
        self.with_router(|r| r.on_solid(p, b))
    }

    pub fn input(&mut self, name: &str, p: Point) -> WiringResult {
        self.with_router(|r| r.input(name, p))
    }

    pub fn rep(&mut self, p: Point, dir: &str) -> WiringResult {
        self.with_router(|r| r.rep(p, dir))
    }

    pub fn replace(&mut self, p: Point, b: &str) -> WiringResult {
        self.with_router(|r| r.replace(p, b))
    }

    /// Route with strength-exact 15-block repeater spacing (`DEFAULT_SPAN = 14`).
    pub fn path(&mut self, name: &str, points: &[Point], first: bool, last: bool) -> WiringResult {
        self.with_router(|r| r.path(name, points, first, last).map(|_| ()))
    }

    pub fn path_with_span(
        &mut self,
        name: &str,
        points: &[Point],
        first: bool,
        last: bool,
        span: usize,
    ) -> WiringResult {
        self.with_router(|r| r.path_with_span(name, points, first, last, span).map(|_| ()))
    }

    pub fn or_into(&mut self, name: &str, points: &[Point], target: Point) -> WiringResult {
        self.with_router(|r| r.or_into(name, points, target).map(|_| ()))
    }

    pub fn equalize_delay(&mut self, start: Point, dx: i32, dz: i32, extra_gt: u32) -> WiringResult<u32> {
        self.with_router(|r| r.equalize_delay(start, dx, dz, extra_gt))
    }

    pub fn feed_ram_bottom_pin(&mut self, name: &str, pts_to_approach: &[Point], dst: Point) -> WiringResult {
        self.with_router(|r| r.feed_vertical_pin(name, pts_to_approach, dst).map(|_| ()))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn glow_riser_up(
        &mut self,
        label: &str,
        x: i32,
        z: i32,
        y_lo: i32,
        y_hi: i32,
        entry_from: Dir,
        exit_to: Dir,
    ) -> WiringResult<TowerEndpoints> {
        self.with_router(|r| r.glow_riser_up(label, x, z, y_lo, y_hi, entry_from, exit_to))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn glass_tower_up(
        &mut self,
        label: &str,
        x: i32,
        z: i32,
        y_lo: i32,
        y_hi: i32,
        entry_from: Dir,
        exit_to: Dir,
    ) -> WiringResult<TowerEndpoints> {
        self.with_router(|r| r.glass_tower_up(label, x, z, y_lo, y_hi, entry_from, exit_to))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spiral_drop_down(
        &mut self,
        label: &str,
        x: i32,
        z: i32,
        y_hi: i32,
        y_lo: i32,
        entry_from: Dir,
        exit_to: Dir,
    ) -> WiringResult<TowerEndpoints> {
        self.with_router(|r| r.spiral_drop_down(label, x, z, y_hi, y_lo, entry_from, exit_to))
    }
}
