//! Redstone simulation support using MCHPRS
//!
//! This module is only available when the `simulation` feature is enabled.
//! It provides integration with the MCHPRS redstone simulator for:
//! - Simulating redstone circuits
//! - Generating truth tables
//! - Analyzing circuit behavior
//!
//! # Example
//!
//! ```
//! use nucleation::simulation::{BlockPos, MchprsWorld};
//!
//! // `schematic` is a lever at x=0 wired to a lamp at x=3.
//! # use nucleation::UniversalSchematic;
//! # let mut schematic = UniversalSchematic::new("lever and lamp".into());
//! # for x in 0..4 {
//! #     schematic.set_block_str(x, 0, 0, "minecraft:stone");
//! # }
//! # schematic.set_block_str(0, 1, 0, "minecraft:lever[facing=east,powered=false,face=floor]");
//! # for x in 1..3 {
//! #     schematic.set_block_str(x, 1, 0, "minecraft:redstone_wire[power=0,east=side,west=side,north=none,south=none]");
//! # }
//! # schematic.set_block_str(3, 1, 0, "minecraft:redstone_lamp[lit=false]");
//! let mut world = MchprsWorld::new(schematic)?;
//!
//! // Interact with levers
//! world.on_use_block(BlockPos::new(0, 1, 0));
//! world.tick(20);
//! world.flush();
//!
//! // Check lamp state
//! assert!(world.is_lit(BlockPos::new(3, 1, 0)));
//! # Ok::<(), String>(())
//! ```

pub mod analysis;
pub mod circuit_builder;
pub mod fingerprint;
pub mod graph;
mod mchprs_world;
#[cfg(test)]
mod tests;
mod truth_table;
pub mod typed_executor;

pub use analysis::GraphFeatures;
pub use circuit_builder::CircuitBuilder;
pub use fingerprint::{GraphFingerprintSpec, RedstoneFingerprint};
pub use graph::{
    ComparatorMode, LinkKind, RedstoneGraph, RedstoneLink, RedstoneNode, RedstoneNodeKind,
};
pub use mchprs_world::{CustomIoChange, MchprsWorld, MchprsWorldError, SimulationOptions};
pub use truth_table::generate_truth_table;

// Re-export commonly used MCHPRS types for convenience
pub use mchprs_blocks::BlockPos;
