//! Standalone remote compute worker for Nucleation regions.
//!
//! Usage:
//!   nucleation-worker [--bind 0.0.0.0:25595] [--token SECRET]

mod protocol;
mod server;

use server::WorkerState;
use std::net::TcpListener;

fn main() {
    let mut bind_addr = String::from("0.0.0.0:25595");
    let mut token: Option<String> = std::env::var("NUCLEATION_WORKER_TOKEN")
        .ok()
        .filter(|s| !s.is_empty());

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--bind" | "-b" if i + 1 < args.len() => {
                bind_addr = args[i + 1].clone();
                i += 2;
            }
            "--token" | "-t" if i + 1 < args.len() => {
                token = Some(args[i + 1].clone());
                i += 2;
            }
            "--help" | "-h" => {
                println!(
                    "nucleation-worker v{}\n\
                     Remote compute node for Nucleation mc-tick + Cranelift JIT regions.\n\n\
                     Options:\n\
                     \x20 -b, --bind <addr:port>   Listen address (default 0.0.0.0:25595)\n\
                     \x20 -t, --token <secret>     Optional shared bearer token (or NUCLEATION_WORKER_TOKEN)",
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
    println!(
        "[nucleation-worker] listening on {} ({}-{}, {} cores, auth={})",
        bind_addr,
        std::env::consts::OS,
        std::env::consts::ARCH,
        cores,
        if token.is_some() { "token" } else { "open" }
    );

    let state = WorkerState::new(token);
    if let Err(e) = server::serve(listener, state) {
        eprintln!("[nucleation-worker] server stopped with error: {e}");
        std::process::exit(1);
    }
}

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

    #[test]
    fn roundtrip_ping_create_step_checkpoint_and_destroy() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = WorkerState::new(Some("secret123".into()));
        let st_bg = std::sync::Arc::clone(&state);
        std::thread::spawn(move || {
            let _ = server::serve(listener, st_bg);
        });

        let mut stream = TcpStream::connect(addr).unwrap();
        stream.set_nodelay(true).unwrap();

        // 1. Ping works before auth
        let (st, payload) = rpc(&mut stream, protocol::OP_PING, 0, &[]);
        assert_eq!(st, protocol::STATUS_OK);
        let mut r = Reader::new(&payload);
        assert_eq!(r.read_u32().unwrap(), protocol::PROTOCOL_VERSION);
        assert!(r.read_u32().unwrap() >= 1);

        // 2. Unauthenticated create fails
        let (st, _) = rpc(&mut stream, protocol::OP_STATS, 0, &[]);
        assert_eq!(st, protocol::STATUS_ERR);

        // 3. Auth succeeds
        let mut w = Writer::with_capacity(32);
        w.write_string("secret123");
        let (st, _) = rpc(&mut stream, protocol::OP_AUTH, 0, w.as_bytes());
        assert_eq!(st, protocol::STATUS_OK);

        // 4. Create a tiny 3x1x1 lever -> dust -> lamp region
        w.clear();
        w.write_i32_slice(&[0, 0, 0, 3, 1, 1, 4671]);
        w.write_string_slice(&[
            "minecraft:air".into(),
            "minecraft:lever[face=floor,facing=east,powered=false]".into(),
            "minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]".into(),
            "minecraft:redstone_lamp[lit=false]".into(),
        ]);
        w.write_i32_slice(&[0, 0, 0, 1, 1, 0, 0, 2, 2, 0, 0, 3]);
        w.write_i32_slice(&[]); // block_entities
        w.write_i32_slice(&[]); // comparators
        w.write_i32_slice(&[]); // container headers
        w.write_string_slice(&[]); // container names
        w.write_i32_slice(&[]); // container slots
        w.write_string_slice(&[]); // item names
        w.write_i32_slice(&[]); // pending ticks
        let (st, payload) = rpc(&mut stream, protocol::OP_CREATE, 0, w.as_bytes());
        assert_eq!(st, protocol::STATUS_OK);
        let handle = Reader::new(&payload).read_i64().unwrap() as u64;
        assert!(handle > 0);

        // 5. Save checkpoint at tick 0
        let (st, payload) = rpc(&mut stream, protocol::OP_SAVE_CHECKPOINT, handle, &[]);
        assert_eq!(st, protocol::STATUS_OK);
        assert_eq!(Reader::new(&payload).read_i64().unwrap(), 0);

        // 6. Flip lever & step 4 ticks via OP_STEP_INTO_BUFFER
        w.clear();
        w.write_i32(0);
        w.write_i32(0);
        w.write_i32(0);
        let (st, _) = rpc(&mut stream, protocol::OP_USE_BLOCK, handle, w.as_bytes());
        assert_eq!(st, protocol::STATUS_OK);

        w.clear();
        w.write_i64(4);
        w.write_bool(false);
        w.write_bool(true);
        w.write_bool(false);
        let (st, payload) = rpc(&mut stream, protocol::OP_STEP_INTO_BUFFER, handle, w.as_bytes());
        assert_eq!(st, protocol::STATUS_OK);
        assert!(payload.len() >= mc_tick_jni::engine::BUFFER_HEADER_BYTES);
        let ticks_run = i64::from_le_bytes(payload[0..8].try_into().unwrap());
        let blk_deltas = i64::from_le_bytes(payload[56..64].try_into().unwrap());
        assert_eq!(ticks_run, 4);
        assert!(blk_deltas >= 2, "expected lever+wire+lamp deltas, got {blk_deltas}");

        // 7. Rewind checkpoint back to tick 0
        let (st, payload) = rpc(&mut stream, protocol::OP_RESTORE_CHECKPOINT, handle, &[]);
        assert_eq!(st, protocol::STATUS_OK);
        assert_eq!(Reader::new(&payload).read_i64().unwrap(), 0);

        // 8. Destroy cleanly
        let (st, _) = rpc(&mut stream, protocol::OP_DESTROY, handle, &[]);
        assert_eq!(st, protocol::STATUS_OK);
        state.shutdown();
    }
}
