//! Typed circuit executor for high-level redstone circuit interaction
//!
//! This module provides a type-safe interface for interacting with redstone circuits,
//! allowing you to define inputs/outputs with semantic types (integers, floats, arrays, etc.)
//! and automatically handle the conversion to/from physical redstone signals.
//!
//! # Architecture
//!
//! The system works in two stages:
//! 1. **Type → Binary**: Convert high-level types (u32, ascii, etc.) to bit arrays
//! 2. **Binary → Physical**: Spread bits across physical redstone positions (nibbles 0-15)
//!
//! # Features
//!
//! ## Type System
//! - **Scalars**: `UnsignedInt`, `SignedInt`, `Float32`, `Boolean`, `Ascii`
//! - **Collections**: `Array`, `Matrix`, `PixelBuffer`, `Struct`
//! - **Extensible**: Easy to add new types
//!
//! ## Layout Functions
//! - **OneToOne**: 1 bit per nibble (traditional redstone)
//! - **Packed4**: 4 bits per nibble (efficient)
//! - **Custom**: Arbitrary bit-to-position mappings
//! - **2D Layouts**: RowMajor, ColumnMajor, Scanline, Tiled
//! - **Chunked**: For streaming data
//!
//! ## Execution Modes
//! - **FixedTicks**: Run for a specific number of ticks
//! - **UntilCondition**: Run until an output meets a condition
//! - **UntilStable**: Run until outputs stabilize
//! - **UntilChange**: Run until any output changes
//!
//! ## State Management
//! - **Stateless**: Reset before each execution (default)
//! - **Stateful**: Preserve state between executions
//! - **Manual**: User-controlled reset
//!
//! # Quick Start
//!
//! ```
//! use nucleation::simulation::typed_executor::*;
//! use nucleation::simulation::{BlockPos, MchprsWorld, SimulationOptions};
//! use std::collections::HashMap;
//!
//! // `schematic` holds eight parallel wires along X, one per bit.
//! # use nucleation::UniversalSchematic;
//! # let mut schematic = UniversalSchematic::new("wires".into());
//! # for z in (0..16).step_by(2) {
//! #     for x in 0..3 {
//! #         schematic.set_block_str(x, 0, z, "minecraft:stone");
//! #         schematic.set_block_str(x, 1, z, "minecraft:redstone_wire[power=0,east=side,west=side,north=none,south=none]");
//! #     }
//! # }
//! let inputs_at: Vec<_> = (0..8).map(|bit| (0, 1, bit * 2)).collect();
//! let outputs_at: Vec<_> = (0..8).map(|bit| (2, 1, bit * 2)).collect();
//!
//! // Signals are injected and read at these positions, so the world must know them.
//! let options = SimulationOptions {
//!     custom_io: inputs_at
//!         .iter()
//!         .chain(&outputs_at)
//!         .map(|&(x, y, z)| BlockPos::new(x, y, z))
//!         .collect(),
//!     ..Default::default()
//! };
//! let world = MchprsWorld::with_options(schematic, options)?;
//!
//! // Build IO layout
//! let byte = IoType::UnsignedInt { bits: 8 };
//! let layout = IoLayoutBuilder::new()
//!     .add_input("a", byte.clone(), LayoutFunction::OneToOne, inputs_at)?
//!     .add_output("result", byte, LayoutFunction::OneToOne, outputs_at)?
//!     .build();
//!
//! // Create executor from world and layout
//! let mut executor = TypedCircuitExecutor::from_layout(world, layout);
//!
//! // Execute with typed inputs
//! let inputs = HashMap::from([("a".to_string(), Value::U32(42))]);
//! let result = executor.execute(inputs, ExecutionMode::FixedTicks { ticks: 10 })?;
//!
//! // Get typed output
//! assert_eq!(result.outputs["result"], Value::U32(42));
//! # Ok::<(), String>(())
//! ```
//!
//! # Advanced Usage
//!
//! ## Conditional Execution
//!
//! ```
//! # use nucleation::definition_region::DefinitionRegion;
//! # use nucleation::simulation::{typed_executor::*, CircuitBuilder};
//! # use nucleation::UniversalSchematic;
//! # use std::collections::HashMap;
//! # let mut schematic = UniversalSchematic::new("wire".into());
//! # for x in 0..3 {
//! #     schematic.set_block_str(x, 0, 0, "minecraft:stone");
//! #     schematic.set_block_str(x, 1, 0, "minecraft:redstone_wire[power=0,east=side,west=side,north=none,south=none]");
//! # }
//! # let at = |x| DefinitionRegion::from_bounds((x, 1, 0), (x, 1, 0));
//! # let mut executor = CircuitBuilder::new(schematic)
//! #     .with_input("go", IoType::Boolean, LayoutFunction::OneToOne, at(0))?
//! #     .with_output("done", IoType::Boolean, LayoutFunction::OneToOne, at(2))?
//! #     .build()?;
//! # let inputs = HashMap::from([("go".to_string(), Value::Bool(true))]);
//! // Run until "done" flag is true
//! let result = executor.execute(
//!     inputs,
//!     ExecutionMode::UntilCondition {
//!         output_name: "done".to_string(),
//!         condition: OutputCondition::Equals(Value::Bool(true)),
//!         max_ticks: 1000,
//!         check_interval: 10,
//!     },
//! )?;
//!
//! assert!(result.condition_met);
//! println!("Completed in {} ticks", result.ticks_elapsed);
//! # Ok::<(), String>(())
//! ```
//!
//! ## Stateful Circuits
//!
//! ```
//! # use nucleation::definition_region::DefinitionRegion;
//! # use nucleation::simulation::{typed_executor::*, CircuitBuilder};
//! # use nucleation::UniversalSchematic;
//! # use std::collections::HashMap;
//! # let mut schematic = UniversalSchematic::new("wire".into());
//! # for x in 0..3 {
//! #     schematic.set_block_str(x, 0, 0, "minecraft:stone");
//! #     schematic.set_block_str(x, 1, 0, "minecraft:redstone_wire[power=0,east=side,west=side,north=none,south=none]");
//! # }
//! # let at = |x| DefinitionRegion::from_bounds((x, 1, 0), (x, 1, 0));
//! # let mut executor = CircuitBuilder::new(schematic)
//! #     .with_input("go", IoType::Boolean, LayoutFunction::OneToOne, at(0))?
//! #     .with_output("done", IoType::Boolean, LayoutFunction::OneToOne, at(2))?
//! #     .build()?;
//! # let mode = || ExecutionMode::FixedTicks { ticks: 5 };
//! # let set = HashMap::from([("go".to_string(), Value::Bool(true))]);
//! // Preserve state between executions (e.g., for counters, memory)
//! executor.set_state_mode(StateMode::Stateful);
//!
//! executor.execute(set, mode())?;
//! // No inputs this time: the signal set above is still there.
//! let result = executor.execute(HashMap::new(), mode())?;
//! assert_eq!(result.outputs["done"], Value::Bool(true));
//! # Ok::<(), String>(())
//! ```
//!
//! ## Auto Layout Inference
//!
//! ```
//! use nucleation::simulation::typed_executor::{IoLayoutBuilder, IoType};
//!
//! // Automatically infer OneToOne or Packed4 based on position count
//! let positions: Vec<_> = (0..8).map(|z| (0, 1, z)).collect();
//! let layout = IoLayoutBuilder::new()
//!     .add_input_auto("a", IoType::UnsignedInt { bits: 32 }, positions)? // 8 nibbles
//!     .build();
//!
//! assert_eq!(layout.inputs["a"].positions.len(), 8);
//! # Ok::<(), String>(())
//! ```

pub mod backend;
mod compiled;
mod executor;
pub mod insign_io;
#[cfg(feature = "mc-tick")]
pub mod selftest;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod integration_tests;

// The IO data layer (types, values, layouts, sorting) lives in the core
// `crate::io_contract` module so contracts stay usable without the
// simulation feature; it is re-exported here for API compatibility.
pub use crate::io_contract::sort_strategy;
pub use crate::io_contract::{
    IoLayout, IoLayoutBuilder, IoMapping, IoType, LayoutFunction, SortStrategy, Value,
};

// Public API
#[cfg(feature = "mc-tick")]
pub use backend::McTickBackend;
pub use backend::{
    standard_io_extra_states, BackendCircuitExecutor, CallTrace, MchprsBackend, PortTiming,
    SimBackend,
};
pub use compiled::{COMPILED_MAGIC, COMPILED_VERSION};
pub use executor::{
    ExecutionMode, ExecutionResult, IoLayoutInfo, LayoutInfo, OutputCondition, StateMode,
    TypedCircuitExecutor,
};
pub use insign_io::{
    create_executor_from_insign, create_executor_from_insign_with_options,
    parse_io_layout_from_insign, InsignCircuit, InsignIoError, Observe,
};
#[cfg(feature = "mc-tick")]
pub use selftest::{
    bench_circuit, run_step, run_suite, run_test, BenchOptions, BenchReport, Quartiles,
    StepReport, SuiteReport, TestReport,
};
