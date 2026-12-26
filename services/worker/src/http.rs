//! Minimal zero-dependency HTTP server for Kubernetes liveness/readiness probes
//! and Prometheus metrics (`/healthz`, `/readyz`, `/metrics`).

use crate::server::WorkerState;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub fn spawn_metrics_server(bind_addr: String, state: Arc<WorkerState>) -> std::io::Result<()> {
    let listener = TcpListener::bind(&bind_addr)?;
    listener.set_nonblocking(true)?;
    println!("[nucleation-worker] health/metrics HTTP listening on http://{bind_addr} (/healthz, /readyz, /metrics)");

    thread::Builder::new()
        .name("nuc-worker-http".into())
        .spawn(move || loop {
            if state.is_shutdown() {
                break;
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let st = Arc::clone(&state);
                    // One thread each: a client that connects and says nothing
                    // must not make the next liveness probe time out.
                    let _ = thread::Builder::new()
                        .name("nuc-worker-probe".into())
                        .spawn(move || handle_http(stream, &st));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(25));
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(50));
                }
            }
        })?;
    Ok(())
}

fn handle_http(mut stream: TcpStream, state: &WorkerState) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    // The request line may arrive in pieces; the rest of the request is unused.
    let mut buf = [0u8; 2048];
    let mut n = 0;
    while n < buf.len() && !buf[..n].contains(&b'\n') {
        match stream.read(&mut buf[n..])? {
            0 => break,
            read => n += read,
        }
    }
    if n == 0 {
        return Ok(());
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let first_line = req.lines().next().unwrap_or("");
    let path = first_line.split_whitespace().nth(1).unwrap_or("/");
    let path = path.split('?').next().unwrap_or(path);

    let (status, content_type, body) = match path {
        "/healthz" | "/livez" => ("200 OK", "text/plain; charset=utf-8", "ok\n".to_string()),
        "/readyz" => {
            if state.is_draining() {
                ("503 Service Unavailable", "text/plain; charset=utf-8", "draining\n".to_string())
            } else if state.is_at_capacity() {
                ("503 Service Unavailable", "text/plain; charset=utf-8", "at capacity\n".to_string())
            } else {
                ("200 OK", "text/plain; charset=utf-8", "ready\n".to_string())
            }
        }
        "/metrics" => (
            "200 OK",
            "text/plain; version=0.0.4; charset=utf-8",
            state.render_prometheus_metrics(),
        ),
        _ => ("404 Not Found", "text/plain; charset=utf-8", "not found\n".to_string()),
    };

    let resp = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n\
         {body}",
        body.len()
    );
    stream.write_all(resp.as_bytes())?;
    stream.flush()
}
