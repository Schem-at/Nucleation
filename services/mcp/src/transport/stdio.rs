//! Line-delimited JSON-RPC 2.0 Stdio transport for MCP.
//!
//! Strictly reserves `stdout` for JSON-RPC frames; all diagnostic messages go to `stderr`.

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::protocol::{JsonRpcRequest, JsonRpcResponse, ERR_PARSE};
use crate::server::McpServer;
use crate::transport::next_event;

/// Run `server` over stdin/stdout until EOF.
pub async fn run_stdio(server: McpServer) -> Result<(), String> {
    let stdin = tokio::io::stdin();
    let stdout = std::sync::Arc::new(tokio::sync::Mutex::new(tokio::io::stdout()));

    // Forward server-initiated notifications (e.g. `notifications/tools/list_changed`) to stdout.
    let mut nrx = server.subscribe_notifications();
    let out_notify = stdout.clone();
    let notify_handle = tokio::spawn(async move {
        while let Some(note) = next_event(&mut nrx).await {
            if let Ok(line) = serde_json::to_string(&note) {
                let mut g = out_notify.lock().await;
                let _ = g.write_all(line.as_bytes()).await;
                let _ = g.write_all(b"\n").await;
                let _ = g.flush().await;
            }
        }
    });

    // Read bytes, not `lines()`: one line of invalid UTF-8 is a parse error for
    // that request, not a reason to end the session.
    let mut reader = BufReader::new(stdin);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader
            .read_until(b'\n', &mut line)
            .await
            .map_err(|e| format!("stdin read error: {e}"))?;
        if read == 0 {
            break;
        }
        let trimmed = line.trim_ascii();
        if trimmed.is_empty() {
            continue;
        }
        let resp = match serde_json::from_slice::<JsonRpcRequest>(trimmed) {
            Ok(req) => server.handle_request(req).await,
            Err(e) => Some(JsonRpcResponse::err(
                serde_json::Value::Null,
                ERR_PARSE,
                format!("parse error: {e}"),
                None,
            )),
        };
        if let Some(resp) = resp {
            let encoded = serde_json::to_string(&resp).map_err(|e| e.to_string())?;
            let mut g = stdout.lock().await;
            g.write_all(encoded.as_bytes())
                .await
                .map_err(|e| format!("stdout write: {e}"))?;
            g.write_all(b"\n")
                .await
                .map_err(|e| format!("stdout write: {e}"))?;
            g.flush().await.map_err(|e| format!("stdout flush: {e}"))?;
        }
    }

    notify_handle.abort();
    Ok(())
}
