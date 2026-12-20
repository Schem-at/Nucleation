//! Structured error types for [`crate`] compilation and execution.

use std::fmt;

/// Error returned when capturing, tracing, lowering, or executing a compiled
/// redstone circuit on CPU or GPU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompileError {
    /// The simulation still has scheduled ticks or events pending.
    NotQuiescent,
    /// Dynamic entities (minecarts, item entities, mobs) require tick simulation.
    DynamicEntities,
    /// The circuit contains a block that cannot be lowered to the signal IR.
    UnsupportedComponent(String),
    /// An unclocked combinational feedback loop was encountered during tracing.
    FeedbackCycle(String),
    /// An input, clock, or probe coordinate was invalid or mismatched.
    InvalidPin(String),
    /// Input or output slice length did not match the compiled circuit width.
    WidthMismatch {
        expected_inputs: usize,
        got_inputs: usize,
        expected_outputs: usize,
        got_outputs: usize,
    },
    /// The circuit exceeded a safety or resource limit.
    LimitExceeded(String),
    /// Native CPU (Cranelift) code generation failed.
    Codegen(String),
    /// GPU device initialization, shader compilation, or dispatch failed.
    Gpu(String),
    /// Other compilation or runtime failure.
    Other(String),
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotQuiescent => f.write_str("settle the simulation before compilation"),
            Self::DynamicEntities => f.write_str("dynamic entities require tick simulation"),
            Self::UnsupportedComponent(msg)
            | Self::FeedbackCycle(msg)
            | Self::InvalidPin(msg)
            | Self::LimitExceeded(msg)
            | Self::Codegen(msg)
            | Self::Gpu(msg)
            | Self::Other(msg) => f.write_str(msg),
            Self::WidthMismatch {
                expected_inputs,
                got_inputs,
                expected_outputs,
                got_outputs,
            } => write!(
                f,
                "wrong input or output width (expected {expected_inputs} inputs and {expected_outputs} outputs, got {got_inputs} and {got_outputs})"
            ),
        }
    }
}

impl std::error::Error for CompileError {}

impl From<CompileError> for String {
    fn from(err: CompileError) -> Self {
        err.to_string()
    }
}

impl From<String> for CompileError {
    fn from(msg: String) -> Self {
        if msg.contains("settle the simulation") {
            Self::NotQuiescent
        } else if msg.contains("dynamic entities") {
            Self::DynamicEntities
        } else if msg.starts_with("unsupported component") {
            Self::UnsupportedComponent(msg)
        } else if msg.contains("feedback") || msg.contains("cycle") {
            Self::FeedbackCycle(msg)
        } else if msg.contains("limit") || msg.contains("too many") || msg.contains("exceeds") {
            Self::LimitExceeded(msg)
        } else if msg.contains("lever") || msg.contains("probe") || msg.contains("clock") {
            Self::InvalidPin(msg)
        } else {
            Self::Other(msg)
        }
    }
}

impl From<&str> for CompileError {
    fn from(msg: &str) -> Self {
        Self::from(msg.to_string())
    }
}
