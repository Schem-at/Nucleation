//! A Minecraft world that is its own test suite.
//!
//! Every plot in an oracle world is a small build next to a chest, and the
//! chest holds a written book saying what to do to the build and what should
//! happen ([`spec`]). [`scan`] opens the save and finds them all; [`run`] puts
//! each through mc-tick; [`export`] writes the same plots out for real
//! Minecraft; [`capture`] compares the two, tick by tick; [`ledger`] remembers
//! where they are known to differ.
//!
//! The spec lives in the world rather than beside it so that Minecraft itself
//! carries it forward: when a new version opens the save, its own data fixers
//! upgrade blocks, block entities and books together.

mod advanced_mechanics;
pub mod anvil;
pub mod book;
pub mod capture;
pub mod catalog;
mod circuits_deep;
mod cruiser;
pub mod dashboard;
mod edge_cases;
mod elevator;
mod entities;
mod explosions_sculk;
pub mod export;
mod fluids;
pub mod generate;
pub mod ledger;
mod machines;
mod minecarts;
mod physics_deep;
mod projectiles;
mod redstone_deep;
pub mod run;
pub mod scan;
mod slime_ir;
mod slimestone;
pub mod spec;
pub mod state;
