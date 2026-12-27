//! The JSON-RPC layer: what a client gets back for requests that are not well formed.
mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use common::{request, TempDir};
use nucleation_mcp::McpServer;
#[cfg(feature = "http")]
use nucleation_mcp::transport::http::{serve_listener, HttpOptions};
use serde_json::{json, Value};

/// The error code and id a message must be answered with, or `None` for no answer at all.
/// The id is null when the message's own could not be read.
type Answer = Option<(i64, Value)>;

fn malformed() -> Vec<(Vec<u8>, Answer)> {
    let deep = "[".repeat(100_000);
    let mut cases: Vec<(Vec<u8>, Answer)> = vec![
        (b"{".to_vec(), Some((-32700, Value::Null))),
        (b"nonsense".to_vec(), Some((-32700, Value::Null))),
        (b"\xff\xfe\x00".to_vec(), Some((-32700, Value::Null))),
        (b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"} trailing".to_vec(), Some((-32700, Value::Null))),
        (deep.into_bytes(), Some((-32700, Value::Null))),
    ];
    for (request, answer) in [
        (json!([]), Some((-32600, Value::Null))),
        (json!(5), Some((-32600, Value::Null))),
        (json!("ping"), Some((-32600, Value::Null))),
        (json!({}), Some((-32600, Value::Null))),
        (json!({"id":4,"method":"ping"}), Some((-32600, json!(4)))),
        (json!({"jsonrpc":"1.0","id":5,"method":"ping"}), Some((-32600, json!(5)))),
        (json!({"jsonrpc":"2.0","id":6}), Some((-32600, json!(6)))),
        (json!({"jsonrpc":"2.0","id":7,"method":9}), Some((-32600, json!(7)))),
        (json!({"jsonrpc":"2.0","id":{"a":1},"method":"ping"}), Some((-32600, Value::Null))),
        (json!({"jsonrpc":"2.0","id":"s","method":"no/such"}), Some((-32601, json!("s")))),
        (json!({"jsonrpc":"2.0","id":8,"method":"tools/call"}), Some((-32602, json!(8)))),
        (json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{}}), Some((-32602, json!(9)))),
        (json!({"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"no_such"}}), Some((-32602, json!(10)))),
        (json!({"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"run","arguments":"x"}}), Some((-32602, json!(11)))),
        (json!({"jsonrpc":"2.0","id":12,"method":"resources/read","params":[1,2]}), Some((-32602, json!(12)))),
        (json!({"jsonrpc":"2.0","id":13,"method":"tasks/get","params":{"taskId":5}}), Some((-32602, json!(13)))),
        (json!({"jsonrpc":"2.0","method":"notifications/initialized"}), None),
        (json!({"jsonrpc":"2.0","method":"no/such/notification","params":7}), None),
    ] {
        cases.push((request.to_string().into_bytes(), answer));
    }
    cases
}

#[test]
fn stdio_answers_every_malformed_line_and_keeps_going() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_nucleation-mcp"))
        .arg("--ephemeral")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut next = || serde_json::from_str::<Value>(&lines.next().expect("the server stopped").unwrap()).unwrap();
    for (line, answer) in malformed() {
        stdin.write_all(&line).unwrap();
        stdin.write_all(b"\n\n").unwrap();
        let text = String::from_utf8_lossy(&line[..line.len().min(120)]).into_owned();
        if let Some((code, id)) = answer {
            let got = next();
            assert_eq!((&got["error"]["code"], &got["id"]), (&json!(code), &id), "{text}");
            assert_eq!(got["jsonrpc"], "2.0");
        }
        // Whatever came before, the next request is answered, and in order.
        stdin.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":\"after\",\"method\":\"ping\"}\n").unwrap();
        assert_eq!(next()["id"], "after", "{text}");
    }
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[cfg(feature = "http")]
#[tokio::test(flavor = "multi_thread")]
async fn http_answers_every_malformed_body() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve_listener(McpServer::new(Default::default()), listener, HttpOptions::default()));
    tokio::task::spawn_blocking(move || {
        for (body, answer) in malformed() {
            let text = String::from_utf8_lossy(&body[..body.len().min(120)]).into_owned();
            let (status, got) = post(&addr.to_string(), &body);
            match answer {
                Some((code, id)) => {
                    let got: Value = serde_json::from_str(&got).unwrap_or_else(|e| panic!("{text}: {e}: {got}"));
                    assert_eq!((&got["error"]["code"], &got["id"]), (&json!(code), &id), "{text}");
                    let bad = matches!(code, -32700 | -32600);
                    assert_eq!(status, if bad { 400 } else { 200 }, "{text}");
                }
                None => assert_eq!(status, 202, "{text}"),
            }
        }
    })
    .await
    .unwrap();
}

#[cfg(feature = "http")]
fn post(addr: &str, body: &[u8]) -> (u16, String) {
    use std::io::Read;
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    write!(
        stream,
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .unwrap();
    stream.write_all(body).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    let status = reply.split(' ').nth(1).unwrap().parse().unwrap();
    (status, reply.split_once("\r\n\r\n").unwrap().1.to_string())
}

#[tokio::test]
async fn an_unsupported_protocol_version_is_not_agreed_to() {
    let server = McpServer::new(Default::default());
    for (asked, agreed) in [
        (json!("2026-07-28"), "2026-07-28"),
        (json!("2025-06-18"), "2025-06-18"),
        (json!("1999-01-01"), "2026-07-28"),
        (json!("latest"), "2026-07-28"),
        (json!(5), "2026-07-28"),
        (Value::Null, "2026-07-28"),
    ] {
        let got = request(&server, "initialize", json!({"protocolVersion":asked})).await.result.unwrap();
        assert_eq!(got["protocolVersion"], agreed, "asked for {asked}");
    }
}

#[test]
fn a_mistyped_option_stops_the_server_from_starting() {
    let tmp = TempDir::new("options");
    for args in [
        &["--toolsets", "hdl,nope"][..],
        &["--exposure", "nope"],
        &["--no-such-option"],
        &["--http", "not-an-address"],
        &["--pack"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_nucleation-mcp"))
            .args(["--work-dir", &tmp.file("home")])
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
        assert!(!err.contains("panicked"), "{err}");
    }
}
