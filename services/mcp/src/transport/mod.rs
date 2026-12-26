//! MCP server transports: Stdio (always enabled) and Streamable HTTP (feature `http`).

pub mod stdio;

#[cfg(feature = "http")]
pub mod http;

use tokio::sync::broadcast::{error::RecvError, Receiver};

/// The next broadcast event, or `None` once the sender is gone.
///
/// A slow client that falls behind loses events; it should not lose the stream.
pub(crate) async fn next_event<T: Clone>(rx: &mut Receiver<T>) -> Option<T> {
    loop {
        match rx.recv().await {
            Ok(event) => return Some(event),
            Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return None,
        }
    }
}
