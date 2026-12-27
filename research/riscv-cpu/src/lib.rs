//! Backplane of the redstone RV32I-G computer. See `ARCHITECTURE.md`.

pub mod bus;
pub mod clock;
pub mod contract;
pub mod dataloop;
pub mod logic;
pub mod plan;
pub mod route;
pub mod verify;

pub use contract::{drc, BuiltTile, BusSpec, DrcReport, PortPin, Violation, P3};
pub use verify::{TileSim, Timing};
