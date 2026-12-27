//! Standalone remote compute worker daemon for Nucleation regions.
//!
//! Designed to run cleanly as a bare-metal systemd daemon, Docker container, or
//! Kubernetes Deployment/StatefulSet with `/healthz`, `/readyz`, `/metrics`,
//! capacity caps (`--max-regions`), orphan reaping, and graceful `SIGTERM` drain.

mod http;
mod protocol;
mod server;

use server::WorkerState;
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// Parse a numeric setting, exiting on a bad value. Falling back to the default
/// would turn a mistyped `--max-regions` into "unlimited".
fn parse_number<T: std::str::FromStr>(name: &str, value: &str) -> T {
    value.parse().unwrap_or_else(|_| {
        eprintln!("{name} must be a non-negative integer, got {value:?}");
        std::process::exit(2);
    })
}

fn env_number<T: std::str::FromStr>(name: &str, default: T) -> T {
    match std::env::var(name) {
        Ok(value) if !value.is_empty() => parse_number(name, &value),
        _ => default,
    }
}

fn main() {
    let mut bind_addr = std::env::var("NUCLEATION_BIND")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| String::from("0.0.0.0:25595"));
    let mut metrics_bind = std::env::var("NUCLEATION_METRICS_BIND")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| String::from("0.0.0.0:9090"));
    let mut token: Option<String> = std::env::var("NUCLEATION_WORKER_TOKEN")
        .ok()
        .filter(|s| !s.is_empty());
    let mut max_regions: usize = env_number("NUCLEATION_MAX_REGIONS", 0);
    let mut max_history_frames: usize = env_number("NUCLEATION_MAX_HISTORY_FRAMES", 0);
    let mut drain_timeout_secs: u64 = env_number("NUCLEATION_DRAIN_TIMEOUT_SECS", 15);

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--bind" | "-b" if i + 1 < args.len() => {
                bind_addr = args[i + 1].clone();
                i += 2;
            }
            "--metrics-bind" | "-m" if i + 1 < args.len() => {
                metrics_bind = args[i + 1].clone();
                i += 2;
            }
            "--token" | "-t" if i + 1 < args.len() => {
                if args[i + 1].is_empty() {
                    // Typically an unset variable: `--token "$TOKEN"`.
                    eprintln!("--token must not be empty; omit it to run without authentication");
                    std::process::exit(2);
                }
                token = Some(args[i + 1].clone());
                i += 2;
            }
            "--max-regions" if i + 1 < args.len() => {
                max_regions = parse_number("--max-regions", &args[i + 1]);
                i += 2;
            }
            "--max-history-frames" if i + 1 < args.len() => {
                max_history_frames = parse_number("--max-history-frames", &args[i + 1]);
                i += 2;
            }
            "--drain-timeout" if i + 1 < args.len() => {
                drain_timeout_secs = parse_number("--drain-timeout", &args[i + 1]);
                i += 2;
            }
            "--help" | "-h" => {
                println!(
                    "nucleation-worker v{}\n\
                     Daemon / Kubernetes compute node for Nucleation mc-tick + Cranelift JIT regions.\n\n\
                     Options (all configurable via env vars):\n\
                     \x20 -b, --bind <addr:port>          RPC listen address [NUCLEATION_BIND=0.0.0.0:25595]\n\
                     \x20 -m, --metrics-bind <addr|off>   HTTP health/Prometheus port [NUCLEATION_METRICS_BIND=0.0.0.0:9090]\n\
                     \x20 -t, --token <secret>            Shared bearer token [NUCLEATION_WORKER_TOKEN]\n\
                     \x20     --max-regions <N>           Capacity cap, 0=unlimited [NUCLEATION_MAX_REGIONS=0]\n\
                     \x20     --max-history-frames <N>    Recorded ticks per region, 0=engine limit (4096) [NUCLEATION_MAX_HISTORY_FRAMES=0]\n\
                     \x20     --drain-timeout <secs>      Graceful SIGTERM drain seconds [NUCLEATION_DRAIN_TIMEOUT_SECS=15]",
                    env!("CARGO_PKG_VERSION")
                );
                return;
            }
            other => {
                eprintln!("Unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }

    let listener = TcpListener::bind(&bind_addr).unwrap_or_else(|e| {
        eprintln!("[nucleation-worker] failed to bind {bind_addr}: {e}");
        std::process::exit(1);
    });
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let state = WorkerState::new(token.clone(), max_regions, max_history_frames);

    if !metrics_bind.eq_ignore_ascii_case("off") && !metrics_bind.eq_ignore_ascii_case("none") {
        if let Err(e) = http::spawn_metrics_server(metrics_bind.clone(), Arc::clone(&state)) {
            eprintln!("[nucleation-worker] failed to bind metrics HTTP {metrics_bind}: {e}");
        }
    }

    install_shutdown_signals(Arc::clone(&state), drain_timeout_secs);

    println!(
        "[nucleation-worker] listening on {} ({}-{}, {} cores, auth={}, max_regions={})",
        bind_addr,
        std::env::consts::OS,
        std::env::consts::ARCH,
        cores,
        if token.is_some() { "token" } else { "open" },
        if max_regions == 0 {
            "unlimited".to_string()
        } else {
            max_regions.to_string()
        }
    );

    if let Err(e) = server::serve(listener, state) {
        eprintln!("[nucleation-worker] server stopped with error: {e}");
        std::process::exit(1);
    }
    println!("[nucleation-worker] graceful shutdown complete.");
}

#[cfg(unix)]
fn install_shutdown_signals(state: Arc<WorkerState>, drain_timeout_secs: u64) {
    let term_flag = Arc::new(AtomicBool::new(false));
    let _ = signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(&term_flag));
    let _ = signal_hook::flag::register(signal_hook::consts::SIGINT, Arc::clone(&term_flag));
    thread::Builder::new()
        .name("nuc-worker-signal".into())
        .spawn(move || {
            while !term_flag.load(Ordering::Relaxed) {
                if state.is_shutdown() {
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
            eprintln!(
                "[nucleation-worker] SIGTERM/SIGINT received — marking /readyz=503 and draining up to {drain_timeout_secs}s..."
            );
            state.begin_drain();
            let deadline = Instant::now() + Duration::from_secs(drain_timeout_secs);
            while Instant::now() < deadline && state.region_count() > 0 {
                thread::sleep(Duration::from_millis(100));
            }
            state.shutdown();
        })
        .ok();
}

#[cfg(not(unix))]
fn install_shutdown_signals(_state: Arc<WorkerState>, _drain_timeout_secs: u64) {}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{Reader, Writer};
    use std::io::{Read, Write};
    use std::net::TcpStream;

    fn rpc(stream: &mut TcpStream, opcode: u8, handle: u64, body: &[u8]) -> (u8, Vec<u8>) {
        let len = (9 + body.len()) as u32;
        stream.write_all(&len.to_le_bytes()).unwrap();
        stream.write_all(&[opcode]).unwrap();
        stream.write_all(&handle.to_le_bytes()).unwrap();
        if !body.is_empty() {
            stream.write_all(body).unwrap();
        }
        stream.flush().unwrap();

        let mut rlen_b = [0u8; 4];
        stream.read_exact(&mut rlen_b).unwrap();
        let rlen = u32::from_le_bytes(rlen_b) as usize;
        let mut buf = vec![0u8; rlen];
        stream.read_exact(&mut buf).unwrap();
        (buf[0], buf[1..].to_vec())
    }

    fn http_get(addr: std::net::SocketAddr, path: &str) -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
            .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        resp
    }

    fn tiny_region_payload() -> Vec<u8> {
        let mut w = Writer::with_capacity(256);
        w.write_i32_slice(&[0, 0, 0, 3, 1, 1, 4671]);
        w.write_string_slice(&[
            "minecraft:air".into(),
            "minecraft:lever[face=floor,facing=east,powered=false]".into(),
            "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]".into(),
            "minecraft:redstone_lamp[lit=false]".into(),
        ]);
        w.write_i32_slice(&[0, 0, 0, 1, 1, 0, 0, 2, 2, 0, 0, 3]);
        w.write_i32_slice(&[]);
        w.write_i32_slice(&[]);
        w.write_i32_slice(&[]);
        w.write_string_slice(&[]);
        w.write_i32_slice(&[]);
        w.write_string_slice(&[]);
        w.write_i32_slice(&[]);
        w.as_bytes().to_vec()
    }

    #[test]
    fn roundtrip_ping_create_step_checkpoint_and_destroy() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = WorkerState::new(Some("secret123".into()), 0, 0);
        let st_bg = Arc::clone(&state);
        thread::spawn(move || {
            let _ = server::serve(listener, st_bg);
        });

        let mut stream = TcpStream::connect(addr).unwrap();
        stream.set_nodelay(true).unwrap();

        let (st, payload) = rpc(&mut stream, protocol::OP_PING, 0, &[]);
        assert_eq!(st, protocol::STATUS_OK);
        assert_eq!(Reader::new(&payload).read_u32().unwrap(), protocol::PROTOCOL_VERSION);

        let (st, _) = rpc(&mut stream, protocol::OP_STATS, 0, &[]);
        assert_eq!(st, protocol::STATUS_ERR);

        let mut w = Writer::with_capacity(32);
        w.write_string("secret123");
        let (st, _) = rpc(&mut stream, protocol::OP_AUTH, 0, w.as_bytes());
        assert_eq!(st, protocol::STATUS_OK);

        let (st, payload) = rpc(&mut stream, protocol::OP_CREATE, 0, &tiny_region_payload());
        assert_eq!(st, protocol::STATUS_OK);
        let handle = Reader::new(&payload).read_i64().unwrap() as u64;
        assert!(handle > 0);

        let (st, payload) = rpc(&mut stream, protocol::OP_SAVE_CHECKPOINT, handle, &[]);
        assert_eq!(st, protocol::STATUS_OK);
        assert_eq!(Reader::new(&payload).read_i64().unwrap(), 0);

        w.clear();
        w.write_i32(0);
        w.write_i32(0);
        w.write_i32(0);
        assert_eq!(rpc(&mut stream, protocol::OP_USE_BLOCK, handle, w.as_bytes()).0, protocol::STATUS_OK);

        w.clear();
        w.write_i64(4);
        w.write_bool(false);
        w.write_bool(true);
        w.write_bool(false);
        let (st, payload) = rpc(&mut stream, protocol::OP_STEP_INTO_BUFFER, handle, w.as_bytes());
        assert_eq!(st, protocol::STATUS_OK);
        let ticks_run = i64::from_le_bytes(payload[0..8].try_into().unwrap());
        let blk_deltas = i64::from_le_bytes(payload[72..80].try_into().unwrap());
        assert_eq!(ticks_run, 4);
        assert!(blk_deltas >= 2, "expected lever+wire+lamp deltas, got {blk_deltas}");

        let (st, payload) = rpc(&mut stream, protocol::OP_RESTORE_CHECKPOINT, handle, &[]);
        assert_eq!(st, protocol::STATUS_OK);
        assert_eq!(Reader::new(&payload).read_i64().unwrap(), 0);

        assert_eq!(rpc(&mut stream, protocol::OP_DESTROY, handle, &[]).0, protocol::STATUS_OK);
        state.shutdown();
    }

    #[test]
    fn hostile_requests_get_errors_and_the_worker_survives() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = WorkerState::new(Some("secret123".into()), 0, 0);
        let st_bg = Arc::clone(&state);
        thread::spawn(move || {
            let _ = server::serve(listener, st_bg);
        });

        // A large frame before authenticating ends the connection.
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(&(100_000_000u32).to_le_bytes()).unwrap();
        assert_eq!(s.read(&mut [0u8; 1]).unwrap_or(0), 0);

        let mut s = TcpStream::connect(addr).unwrap();
        let mut w = Writer::with_capacity(32);
        w.write_string("secret12X");
        assert_eq!(rpc(&mut s, protocol::OP_AUTH, 0, w.as_bytes()).0, protocol::STATUS_ERR);
        w.clear();
        w.write_string("secret123");
        assert_eq!(rpc(&mut s, protocol::OP_AUTH, 0, w.as_bytes()).0, protocol::STATUS_OK);

        // A palette claiming four billion strings.
        w.clear();
        w.write_i32_slice(&[0, 0, 0, 3, 1, 1, 4671]);
        w.write_u32(u32::MAX);
        assert_eq!(rpc(&mut s, protocol::OP_CREATE, 0, w.as_bytes()).0, protocol::STATUS_ERR);

        // A thin region whose simulated margin would need tens of gigabytes.
        w.clear();
        w.write_i32_slice(&[0, 0, 0, 1, 1, 100_000_000, 4671]);
        w.write_string_slice(&["minecraft:air".into()]);
        for _ in 0..4 {
            w.write_i32_slice(&[]);
        }
        for _ in 0..5 {
            w.write_u32(0);
        }
        assert_eq!(rpc(&mut s, protocol::OP_CREATE, 0, w.as_bytes()).0, protocol::STATUS_ERR);

        // Same connection, still serving.
        let (st, _) = rpc(&mut s, protocol::OP_CREATE, 0, &tiny_region_payload());
        assert_eq!(st, protocol::STATUS_OK);
        state.shutdown();
    }

    #[test]
    fn k8s_probes_capacity_limit_and_orphan_reaping() {
        let rpc_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let rpc_addr = rpc_listener.local_addr().unwrap();
        let http_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let http_addr = http_listener.local_addr().unwrap();
        drop(http_listener);

        let state = WorkerState::new(None, 1, 0);
        http::spawn_metrics_server(http_addr.to_string(), Arc::clone(&state)).unwrap();
        let st_bg = Arc::clone(&state);
        thread::spawn(move || {
            let _ = server::serve(rpc_listener, st_bg);
        });

        assert!(http_get(http_addr, "/healthz").starts_with("HTTP/1.1 200 OK"));
        assert!(http_get(http_addr, "/readyz").starts_with("HTTP/1.1 200 OK"));

        // Create 1 region (fills max_regions = 1)
        let mut s = TcpStream::connect(rpc_addr).unwrap();
        assert_eq!(rpc(&mut s, protocol::OP_CREATE, 0, &tiny_region_payload()).0, protocol::STATUS_OK);

        // Second create rejected & /readyz returns 503 at capacity!
        assert_eq!(rpc(&mut s, protocol::OP_CREATE, 0, &tiny_region_payload()).0, protocol::STATUS_ERR);
        assert!(http_get(http_addr, "/readyz").starts_with("HTTP/1.1 503"));
        let metrics = http_get(http_addr, "/metrics");
        assert!(metrics.contains("nucleation_worker_regions 1"));
        assert!(metrics.contains("nucleation_worker_max_regions 1"));

        // Dropping client socket without OP_DESTROY automatically reaps orphaned region!
        drop(s);
        for _ in 0..40 {
            if state.region_count() == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(state.region_count(), 0);
        assert!(http_get(http_addr, "/readyz").starts_with("HTTP/1.1 200 OK"));

        // Draining flips /readyz to 503 while /healthz stays 200
        state.begin_drain();
        assert!(http_get(http_addr, "/healthz").starts_with("HTTP/1.1 200 OK"));
        assert!(http_get(http_addr, "/readyz").starts_with("HTTP/1.1 503"));
        state.shutdown();
    }

    fn wait_for_no_regions(state: &WorkerState, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while state.region_count() > 0 {
            if Instant::now() > deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(25));
        }
        true
    }

    #[test]
    fn a_client_whose_heartbeats_stop_loses_its_regions() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = WorkerState::new(None, 0, 0);
        let st_bg = Arc::clone(&state);
        thread::spawn(move || {
            let _ = server::serve(listener, st_bg);
        });
        let mut keepalive = Writer::with_capacity(4);
        keepalive.write_u32(100);

        // Silent past the limit (1 s in tests), but it never promised heartbeats.
        let mut old = TcpStream::connect(addr).unwrap();
        assert_eq!(rpc(&mut old, protocol::OP_CREATE, 0, &tiny_region_payload()).0, protocol::STATUS_OK);

        let mut s = TcpStream::connect(addr).unwrap();
        assert_eq!(rpc(&mut s, protocol::OP_CREATE, 0, &tiny_region_payload()).0, protocol::STATUS_OK);
        for _ in 0..8 {
            let (st, body) = rpc(&mut s, protocol::OP_KEEPALIVE, 0, keepalive.as_bytes());
            assert_eq!((st, body.len()), (protocol::STATUS_OK, 0));
            thread::sleep(Duration::from_millis(200));
        }
        assert_eq!(state.region_count(), 2);

        // `s` stays open, as it would if the machine behind it had vanished.
        thread::sleep(Duration::from_millis(1500));
        assert_eq!(state.region_count(), 1);
        assert_eq!(rpc(&mut old, protocol::OP_PING, 0, &[]).0, protocol::STATUS_OK);
        drop((s, old));
        assert!(wait_for_no_regions(&state, Duration::from_secs(5)));
        state.shutdown();
    }

    #[test]
    fn keepalive_needs_authentication() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = WorkerState::new(Some("secret123".into()), 0, 0);
        let st_bg = Arc::clone(&state);
        thread::spawn(move || {
            let _ = server::serve(listener, st_bg);
        });
        let mut s = TcpStream::connect(addr).unwrap();
        // Or an anonymous client could replace the login deadline with weeks.
        let body = u32::MAX.to_le_bytes();
        assert_eq!(rpc(&mut s, protocol::OP_KEEPALIVE, 0, &body).0, protocol::STATUS_ERR);
        state.shutdown();
    }

    #[test]
    fn history_is_capped_whatever_the_client_asks_for() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = WorkerState::new(None, 0, 5);
        let st_bg = Arc::clone(&state);
        thread::spawn(move || {
            let _ = server::serve(listener, st_bg);
        });
        let mut s = TcpStream::connect(addr).unwrap();
        let (_, payload) = rpc(&mut s, protocol::OP_CREATE, 0, &tiny_region_payload());
        let handle = Reader::new(&payload).read_i64().unwrap() as u64;
        for requested in [4096, 0] {
            let mut w = Writer::with_capacity(32);
            w.write_bool(true);
            w.write_i32(requested);
            assert_eq!(
                rpc(&mut s, protocol::OP_SET_HISTORY_RECORDING, handle, w.as_bytes()).0,
                protocol::STATUS_OK
            );
            w.clear();
            w.write_i64(40);
            w.write_bool(false);
            w.write_bool(true);
            w.write_bool(false);
            assert_eq!(rpc(&mut s, protocol::OP_STEP_INTO_BUFFER, handle, w.as_bytes()).0, protocol::STATUS_OK);
            let (_, info) = rpc(&mut s, protocol::OP_GET_HISTORY_INFO, handle, &[]);
            // A length-prefixed slice: recording, frames, ...
            assert_eq!(i64::from_le_bytes(info[12..20].try_into().unwrap()), 5, "asked for {requested}");
        }
        state.shutdown();
    }
}
