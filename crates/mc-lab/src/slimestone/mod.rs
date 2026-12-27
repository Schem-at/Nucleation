//! Slimestone: represent, analyse, debug, and build Minecraft flying machines.
//!
//! Eight layers, each usable alone, all sharing one [`BlockMap`]:
//!
//! | Module | Question it answers |
//! |---|---|
//! | [`ir`] | How do I read or write this machine in a few tokens? |
//! | [`adhesion`] | Which blocks hang together, and what separates them? |
//! | [`push_preview`] | What does this piston move, and exactly why not? |
//! | [`kinematics`] | Does it fly? How fast? What jammed, what got left behind? |
//! | [`modules`] | Give me an engine, elevator, dock, or starter known to work. |
//! | [`optimizer`] | It sticks together and is too heavy: which blocks should be honey? |
//! | [`docking`] | Where do the docks and triggers go, so it parks and comes home? |
//! | [`mod@analyze`] | Here is a schematic: what machines are in it, and what is wrong with them? |
//!
//! ```
//! use mc_lab::slimestone::{analyze, FlightConfig, Material, ModuleKind, SlimeIr, Verdict};
//! use mc_tick::Dir;
//!
//! // Build a verified engine, read it as text, and fly it.
//! let engine = ModuleKind::TwoWayEngine.build(Dir::East, Material::Slime).unwrap();
//! let text = SlimeIr::from_blocks(&engine.blocks).to_text();
//! assert_eq!(SlimeIr::parse(&text).unwrap().to_blocks().unwrap(), engine.blocks);
//!
//! let flight = analyze(&engine.blocks, &FlightConfig::kicked(engine.kicks.clone())).unwrap();
//! assert_eq!(flight.verdict, Verdict::Flying);
//! assert!(flight.displacement[0] > 0);
//! ```
//!
//! # One set of push rules
//!
//! [`push_preview`] has to walk the structure itself, because `mc-tick`'s
//! resolver answers only "possible or not" and the point here is to name the
//! block that stopped it. That makes a second copy of the vanilla rules, so the
//! copy is held to the original by a differential test over thousands of random
//! structures, and every block fact (movable, breakable, push-only, sticky) is
//! read from [`mc_tick::VanillaRules`] rather than restated.

pub mod adhesion;
pub mod analyze;
pub mod blocks;
pub mod docking;
pub mod ir;
pub mod kinematics;
pub mod modules;
pub mod optimizer;
pub mod push_preview;

pub use adhesion::{
    AdhesionReport, Boundary, BoundaryKind, Cluster, Island, IslandKind, PistonLink, RiskLevel,
};
pub use analyze::{
    analyze_schematic, BlockCensus, Dock, Finding, FindingKind, Machine, PistonAudit, PistonState,
    Recolor, Severity, SlimestoneAudit,
};
pub use blocks::{canonical_descriptor, BlockMap, Cell, Frame, SlimestoneError};
pub use docking::{dock_solver, DockPlan, Station, Trigger, TriggerKind};
pub use ir::{SlimeIr, SlimeLayer, SlimeSummary, View};
pub use kinematics::{
    analyze, FlightConfig, FlightReport, JamEvent, Kick, LeftBehind, PistonDuty, Placement,
    TrajectoryPoint, Verdict,
};
pub use modules::{Material, Module, ModuleKind};
pub use optimizer::{
    optimize_adhesion, optimize_adhesion_with, AdhesionGoal, AdhesionPlan, PlannedStroke,
};
pub use push_preview::{
    preview_all, preview_pull, preview_push, PistonPreview, PushBlocker, PushFailure, PushPreview,
    RefusedPull, RefusedPullReason, Stroke,
};
