//! MCP server transports: Stdio (always enabled) and Streamable HTTP (feature `http`).

pub mod stdio;

#[cfg(feature = "http")]
pub mod http;
