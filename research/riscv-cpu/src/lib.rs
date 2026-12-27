//! Backplane of the redstone RV32I-G computer. See `ARCHITECTURE.md`.

pub mod assembly;
pub mod bus;
pub mod clock;
pub mod contract;
pub mod cpu;
pub mod dataloop;
pub mod floor;
pub mod gpu_link;
pub mod graphics;
pub mod hash;
pub mod kit;
pub mod logic;
pub mod lsu;
pub mod machine;
pub mod parts;
pub mod plan;
pub mod route;
pub mod select;
pub mod spine;
pub mod verify;
pub mod wall;
pub mod wiring;

pub use contract::{drc, BuiltTile, BusSpec, DrcReport, PortPin, Violation, P3};
pub use verify::{TileSim, Timing};
