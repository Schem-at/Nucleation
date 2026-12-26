//! MCP 2026-07-28 JSON-RPC 2.0 wire types and capability structures,
//! including `io.modelcontextprotocol/skills` (SEP-2640), `io.modelcontextprotocol/tasks` (GA),
//! structured tool outputs (`structuredContent`), and `tools/list_changed`.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Latest MCP protocol revision advertised by `nucleation-mcp`.
pub const PROTOCOL_VERSION: &str = "2026-07-28";

/// Every revision whose messages this server can hold a session in.
const SUPPORTED_VERSIONS: [&str; 5] =
    ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25", PROTOCOL_VERSION];

/// Extension identifier for Skills over MCP (SEP-2640).
pub const EXT_SKILLS: &str = "io.modelcontextprotocol/skills";

/// Extension identifier for MCP Tasks (2026 GA).
pub const EXT_TASKS: &str = "io.modelcontextprotocol/tasks";

/// Tool exposure strategy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ExposureMode {
    /// 8 lean entry-point tools (`workspace`, `catalog`, `exec`, `run`, `batch`, `inspect`,
    /// `sim`, `export`) plus dynamic `enable_toolset` (`notifications/tools/list_changed`).
    #[default]
    Compact,
    /// Expose every registered operation in `OpRegistry` directly as a first-class MCP tool
    /// alongside `skill://` and `nucleation://` resources (ideal for `openai/mcpfs`).
    Flat,
}

impl ExposureMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "compact" | "progressive" => Ok(Self::Compact),
            "flat" | "all" | "mcpfs" => Ok(Self::Flat),
            other => Err(format!(
                "invalid --exposure value {other:?}; expected 'compact' or 'flat'"
            )),
        }
    }
}

/// Incoming JSON-RPC 2.0 request or notification.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

/// Read one request, or the error response it must be answered with.
pub fn parse_request(bytes: &[u8]) -> Result<JsonRpcRequest, Box<JsonRpcResponse>> {
    let fail = |id, code, message| Err(Box::new(JsonRpcResponse::err(id, code, message, None)));
    let message: Value = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        Err(e) => return fail(Value::Null, ERR_PARSE, format!("parse error: {e}")),
    };
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    if !matches!(id, Value::Null | Value::String(_) | Value::Number(_)) {
        return fail(Value::Null, ERR_INVALID_REQUEST, "`id` must be a string or a number".into());
    }
    if message.is_array() {
        return fail(Value::Null, ERR_INVALID_REQUEST, "batches are not supported".into());
    }
    match serde_json::from_value::<JsonRpcRequest>(message) {
        Ok(req) if req.jsonrpc == "2.0" => Ok(req),
        Ok(_) => fail(id, ERR_INVALID_REQUEST, "`jsonrpc` must be \"2.0\"".into()),
        Err(e) => fail(id, ERR_INVALID_REQUEST, format!("invalid request: {e}")),
    }
}

/// Outgoing JSON-RPC 2.0 response.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: Value, code: i32, message: impl Into<String>, data: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data,
            }),
        }
    }
}

/// JSON-RPC 2.0 error object.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Outgoing server-initiated JSON-RPC 2.0 notification.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct JsonRpcNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl JsonRpcNotification {
    pub fn new(method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            method: method.into(),
            params,
        }
    }
}

/// Standard JSON-RPC error codes.
pub const ERR_PARSE: i32 = -32700;
pub const ERR_INVALID_REQUEST: i32 = -32600;
pub const ERR_METHOD_NOT_FOUND: i32 = -32601;
pub const ERR_INVALID_PARAMS: i32 = -32602;
pub const ERR_INTERNAL: i32 = -32603;

/// MCP Tool definition returned by `tools/list`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Value>,
}

/// MCP Tool call result content item.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ContentItem {
    Text {
        text: String,
    },
    Image {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
}

/// Structured MCP `tools/call` response (2026 spec: text content + `structuredContent`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallResult {
    pub content: Vec<ContentItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
}

impl ToolCallResult {
    pub fn ok(summary: impl Into<String>, structured: Value) -> Self {
        Self {
            content: vec![ContentItem::Text {
                text: summary.into(),
            }],
            structured_content: Some(structured),
            is_error: None,
        }
    }

    pub fn ok_with_image(
        summary: impl Into<String>,
        structured: Value,
        png_base64: String,
    ) -> Self {
        Self {
            content: vec![
                ContentItem::Text {
                    text: summary.into(),
                },
                ContentItem::Image {
                    data: png_base64,
                    mime_type: "image/png".into(),
                },
            ],
            structured_content: Some(structured),
            is_error: None,
        }
    }

    pub fn err(message: impl Into<String>, details: Option<Value>) -> Self {
        let msg = message.into();
        let structured = match details {
            Some(d) => json!({ "error": msg, "details": d }),
            None => json!({ "error": msg }),
        };
        Self {
            content: vec![ContentItem::Text { text: msg }],
            structured_content: Some(structured),
            is_error: Some(true),
        }
    }
}

/// Build the `initialize` response payload advertising MCP 2026-07-28 + Skills + Tasks.
pub fn initialize_result(client_protocol: Option<&str>, exposure: ExposureMode) -> Value {
    let negotiated = match client_protocol {
        Some(v) if SUPPORTED_VERSIONS.contains(&v) => v,
        _ => PROTOCOL_VERSION,
    };
    let mode_str = match exposure {
        ExposureMode::Compact => "compact",
        ExposureMode::Flat => "flat",
    };
    json!({
        "protocolVersion": negotiated,
        "capabilities": {
            "tools": {
                "listChanged": true
            },
            "resources": {
                "subscribe": false,
                "listChanged": true
            },
            "extensions": {
                EXT_SKILLS: {
                    "directoryRead": true
                },
                EXT_TASKS: {
                    "requests": {
                        "tools": {
                            "call": {}
                        }
                    },
                    "cancel": {},
                    "update": {}
                }
            }
        },
        "serverInfo": {
            "name": "nucleation-mcp",
            "version": env!("CARGO_PKG_VERSION"),
            "exposure": mode_str
        },
        "instructions": "Interactive Nucleation redstone EDA, mc-tick simulation, and voxel studio MCP server. \
Use `skills/list` to discover workflows (redstone-hdl, mc-tick-debug, voxel-studio, code-mode). \
Use `exec` (sandboxed JS against live `nuc.*` SDK) or `batch` (atomic JSON pipeline) for multi-step wiring and simulations; \
inspect `nucleation://sdk/nuc.d.ts` or call `catalog` to discover all operations."
    })
}
