//! Reusable 3D board-level redstone routing, vertical-tower, timing-budget, and DRC library.
//!
//! Encodes high-density physical redstone engineering primitives:
//! - [`board::BoardRouter`]: strength-exact 15-block repeater spacing across flats, corners,
//!   and stairs; target-block zero-stub redirects (`target_corner`) and inverters
//!   (`target_invert`); wave-timing delay equalization (`equalize_delay`); and 2-torch
//!   vertical pin risers (`feed_vertical_pin`).
//! - [`vertical`]: 2×1 alternating glowstone/glass risers (`glow_riser_up`, safe parallel
//!   pitch = 2), 3×2 glass spiral towers (`glass_tower_up`), 3×3 hollow downward spirals
//!   (`spiral_drop_down`), and multi-bit vertical bus converters (`horizontal_to_vertical_bus`).
//! - [`timing`]: per-net delay and repeater accounting ([`timing::NetTiming`],
//!   [`timing::TimingBudget`]) with critical-path reporting.
//! - [`drc`]: 3D physical crosstalk DRC ([`drc::check_crosstalk`]) and 3D board floorplan
//!   accounting ([`drc::BoardPlanner`]).

pub mod autoplan;
pub mod board;
mod bus;
pub use bus::{stacked_pins, BusOptions, BusPlan};
pub mod drc;
pub mod patterns;
pub mod timing;
pub mod vertical;

pub use autoplan::{
    AutoBoardPlanner, AutoPlanReport, BusNetSpec, BusRouteMode, CandidateSummary, MacroSpec,
    PlanLimits, PlanObjective, PlannedBoard, DEFAULT_TIME_BUDGET,
};

pub use board::{
    mirror, push_stair, repeater_delay, BoardRouter, DEFAULT_SPAN, FLOOR, GLASS, GLOWSTONE, SOLID,
    TARGET,
};
pub use drc::{check_crosstalk, is_solid_opaque, BoardPlanner, CrosstalkIssue, CrosstalkKind, PlacedRegion};
pub use patterns::{
    even_odd_bus_cross, target_tap_array, top_bottom_control_fanout, BusCrossEndpoints, BusPitch,
    DualEndDrive, DualFanoutEndpoints, TargetTapEndpoints, TargetTapKind,
};
pub use timing::{NetTiming, TimingBudget};
pub use vertical::{
    glass_tower_array_up, glass_tower_up, glow_riser_array_up, glow_riser_up,
    horizontal_to_vertical_bus, spiral_drop_array_down, spiral_drop_down, Dir, RiserStyle,
    TowerEndpoints, GLASS_TOWER_FOOTPRINT, GLASS_TOWER_MIN_PITCH_X, GLASS_TOWER_MIN_PITCH_Z,
    GLOW_RISER_FOOTPRINT, GLOW_RISER_MIN_PITCH, SPIRAL_DROP_FOOTPRINT, SPIRAL_DROP_MIN_PITCH_X,
    SPIRAL_DROP_MIN_PITCH_Z,
};
