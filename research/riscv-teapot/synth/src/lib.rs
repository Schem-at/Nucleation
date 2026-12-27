//! RV32I-G "Teapot-1" Redstone Computer — RTL, Physical Cell Library,
//! 128×128 Double-Buffered Copper-Bulb Display, Schematic Synthesizer,
//! Patchable IMEM/DMEM Flasher, and `mc-tick` / `mc-tick-jit` Verifier.

#[path = "../../rtl/sim_rtl.rs"]
pub mod rtl;

pub mod cells;
pub mod display;
pub mod live_core;
pub mod schematic;
