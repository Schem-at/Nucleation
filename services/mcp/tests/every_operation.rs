//! Every registered operation, called through `tools/call` with valid arguments.
#![cfg(all(feature = "code-js", feature = "redstone-jit"))]
mod common;

use std::collections::BTreeSet;

use common::{schema_errors, story, tool, TempDir, NEEDS_PACK, WORKSPACES};
use nucleation_mcp::{McpServer, ServerConfig};
use serde_json::{json, Value};

/// Operations whose valid call is still an error here: there is no server to reach, and the
/// merge is asked for with a stale revision on purpose.
fn expected_error(op: &str) -> Option<&'static str> {
    match op {
        "collab.merge" => Some("revision"),
        op if op.starts_with("live.") => Some("127.0.0.1:9"),
        _ => None,
    }
}

#[tokio::test]
async fn every_operation_works_through_run() {
    let tmp = TempDir::new("every-op");
    let server = McpServer::new(ServerConfig::default());
    for (id, kind) in WORKSPACES {
        tool(&server, "workspace", json!({"action":"create","id":id,"kind":kind,"overwrite":true}))
            .await
            .unwrap();
    }
    let mut seen: BTreeSet<&str> = NEEDS_PACK.into();
    let mut failures = Vec::new();
    let mut handle = Value::Null;
    for call in story(&tmp.0) {
        seen.insert(call.op);
        let mut args = call.args.clone();
        if args["handle"] == "$handle" {
            args["handle"] = handle.clone();
        }
        let schema = &server.registry.get(call.op).unwrap_or_else(|| panic!("no {}", call.op)).args_schema;
        schema_errors(schema, &args, call.op, &mut failures);
        let got = tool(&server, "run", json!({"workspace":call.workspace,"op":call.op,"args":args})).await;
        match (got, expected_error(call.op)) {
            (Ok(v), None) => {
                if let Some(h) = v.get("handle") {
                    handle = h.clone();
                }
                let ok = std::panic::catch_unwind(|| (call.check)(&v)).unwrap_or(false);
                if !ok {
                    let mut text = v.to_string();
                    text.truncate(700);
                    failures.push(format!("{}: unexpected result {text}", call.op));
                }
            }
            (Err(e), Some(want)) if e.contains(want) => {}
            (got, _) => failures.push(format!("{}: {got:?}", call.op)),
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    let all: BTreeSet<&str> = server.registry.all_ops().map(|op| op.name).collect();
    assert_eq!(all.difference(&seen).collect::<Vec<_>>(), Vec::<&&str>::new(), "add these to the story");
}
