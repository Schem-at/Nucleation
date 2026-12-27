//! Multi-client TCP worker server hosting `FabricRegionEngine` instances.
//!
//! Each region handle has its own `Arc<Mutex<FabricRegionEngine>>`, so multiple
//! regions tick concurrently across all cores on the remote machine with zero
//! global lock contention.

use crate::protocol::{self, Reader, Writer};
use mc_tick::inventory::ItemStack;
use mc_tick::Pos;
use mc_tick_jni::engine::{
    self, ContainerSnapshot, FabricRegionEngine, RegionSnapshot, ScheduledTickSnapshot,
    BUFFER_HEADER_BYTES,
};
use mc_tick_jni::evolve_jni::{EvolveRequest, EvolveSnapshot};
use mc_tick_jni::fuzz::{FuzzRequest, FuzzSnapshot};
use mc_tick_jni::panic_message;
use std::collections::HashMap;
use std::io::{BufReader, BufWriter};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// See [`WorkerState::silence_limit`].
const MIN_SILENCE: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });
/// What mc-tick-jni records when no length is given.
const DEFAULT_HISTORY_FRAMES: usize = 512;

pub struct WorkerState {
    next_id: AtomicU64,
    total_steps: AtomicU64,
    total_sim_ticks: AtomicU64,
    active_connections: AtomicU64,
    regions: Mutex<HashMap<u64, Arc<Mutex<FabricRegionEngine>>>>,
    fuzz_snaps: Mutex<HashMap<u64, Arc<FuzzSnapshot>>>,
    evolve_snaps: Mutex<HashMap<u64, Arc<EvolveSnapshot>>>,
    token: Option<String>,
    max_regions: usize,
    max_history_frames: usize,
    draining: AtomicBool,
    shutdown: AtomicBool,
    started_at: Instant,
}

impl WorkerState {
    pub fn new(token: Option<String>, max_regions: usize, max_history_frames: usize) -> Arc<Self> {
        Arc::new(Self {
            next_id: AtomicU64::new(1),
            total_steps: AtomicU64::new(0),
            total_sim_ticks: AtomicU64::new(0),
            active_connections: AtomicU64::new(0),
            regions: Mutex::new(HashMap::new()),
            fuzz_snaps: Mutex::new(HashMap::new()),
            evolve_snaps: Mutex::new(HashMap::new()),
            token,
            max_regions,
            max_history_frames,
            draining: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            started_at: Instant::now(),
        })
    }

    /// How long a client that sends heartbeats may be silent: three of them,
    /// and never so short that a hiccup on either side costs it its regions.
    fn silence_limit(interval: Duration) -> Duration {
        interval.saturating_mul(3).max(MIN_SILENCE)
    }

    /// Ticks of history to keep when a client asks for `requested`; 0 is the
    /// engine's default.
    fn history_capacity(&self, requested: usize) -> usize {
        match (requested, self.max_history_frames) {
            (_, 0) => requested,
            (0, max) => DEFAULT_HISTORY_FRAMES.min(max),
            (_, max) => requested.min(max),
        }
    }

    pub fn begin_drain(&self) {
        self.draining.store(true, Ordering::SeqCst);
    }

    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::SeqCst)
    }

    pub fn shutdown(&self) {
        self.draining.store(true, Ordering::SeqCst);
        self.shutdown.store(true, Ordering::SeqCst);
    }

    pub fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }

    pub fn region_count(&self) -> usize {
        self.regions.lock().unwrap().len()
    }

    pub fn is_at_capacity(&self) -> bool {
        self.max_regions > 0 && self.region_count() >= self.max_regions
    }

    pub fn render_prometheus_metrics(&self) -> String {
        let regions = self.region_count();
        let conns = self.active_connections.load(Ordering::Relaxed);
        let steps = self.total_steps.load(Ordering::Relaxed);
        let ticks = self.total_sim_ticks.load(Ordering::Relaxed);
        let draining = if self.is_draining() { 1 } else { 0 };
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        let uptime = self.started_at.elapsed().as_secs_f64();
        format!(
            "# HELP nucleation_worker_regions Active hosted Nucleation regions on this worker\n\
             # TYPE nucleation_worker_regions gauge\n\
             nucleation_worker_regions {regions}\n\
             # HELP nucleation_worker_max_regions Configured max regions (0 = unlimited)\n\
             # TYPE nucleation_worker_max_regions gauge\n\
             nucleation_worker_max_regions {}\n\
             # HELP nucleation_worker_connections Active client TCP connections\n\
             # TYPE nucleation_worker_connections gauge\n\
             nucleation_worker_connections {conns}\n\
             # HELP nucleation_worker_draining 1 if worker is draining for shutdown\n\
             # TYPE nucleation_worker_draining gauge\n\
             nucleation_worker_draining {draining}\n\
             # HELP nucleation_worker_cpu_cores Available CPU cores on this worker\n\
             # TYPE nucleation_worker_cpu_cores gauge\n\
             nucleation_worker_cpu_cores {cores}\n\
             # HELP nucleation_worker_steps_total Total remote step RPC calls executed\n\
             # TYPE nucleation_worker_steps_total counter\n\
             nucleation_worker_steps_total {steps}\n\
             # HELP nucleation_worker_sim_ticks_total Total simulation ticks executed\n\
             # TYPE nucleation_worker_sim_ticks_total counter\n\
             nucleation_worker_sim_ticks_total {ticks}\n\
             # HELP nucleation_worker_uptime_seconds Worker process uptime in seconds\n\
             # TYPE nucleation_worker_uptime_seconds gauge\n\
             nucleation_worker_uptime_seconds {uptime:.3}\n",
            self.max_regions
        )
    }

    fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn check_accept_new_region(&self) -> Result<(), String> {
        if self.is_draining() {
            return Err("worker is draining for shutdown".into());
        }
        if self.is_at_capacity() {
            return Err(format!(
                "worker at capacity ({}/{})",
                self.region_count(),
                self.max_regions
            ));
        }
        Ok(())
    }

    /// Register an engine, re-checking capacity under the lock: several clients
    /// can pass [`Self::check_accept_new_region`] while their regions load.
    fn insert_region(&self, engine: FabricRegionEngine) -> Result<u64, String> {
        let mut regions = self.regions.lock().unwrap();
        if self.max_regions > 0 && regions.len() >= self.max_regions {
            return Err(format!(
                "worker at capacity ({}/{})",
                regions.len(),
                self.max_regions
            ));
        }
        let id = self.alloc_id();
        regions.insert(id, Arc::new(Mutex::new(engine)));
        Ok(id)
    }

    fn get_region(&self, id: u64) -> Result<Arc<Mutex<FabricRegionEngine>>, String> {
        self.regions
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("unknown region handle {id}"))
    }
}

pub fn serve(listener: TcpListener, state: Arc<WorkerState>) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    loop {
        if state.is_shutdown() {
            break;
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                let _ = stream.set_nonblocking(false);
                let st = Arc::clone(&state);
                thread::Builder::new()
                    .name(format!("nuc-worker-{peer}"))
                    .spawn(move || handle_connection(stream, Some(peer), st))
                    .ok();
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => {
                eprintln!("[nucleation-worker] accept error: {e}");
                thread::sleep(Duration::from_millis(25));
            }
        }
    }
    Ok(())
}

/// Everything a connection created, released when it closes.
#[derive(Default)]
struct Owned {
    regions: Vec<u64>,
    fuzz_snaps: Vec<u64>,
    evolve_snaps: Vec<u64>,
}

struct ConnectionGuard {
    state: Arc<WorkerState>,
    owned: Owned,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.state.active_connections.fetch_sub(1, Ordering::Relaxed);
        for id in &self.owned.fuzz_snaps {
            self.state.fuzz_snaps.lock().unwrap().remove(id);
        }
        for id in &self.owned.evolve_snaps {
            self.state.evolve_snaps.lock().unwrap().remove(id);
        }
        if !self.owned.regions.is_empty() {
            let mut map = self.state.regions.lock().unwrap();
            let mut reaped = 0usize;
            for id in &self.owned.regions {
                if map.remove(id).is_some() {
                    reaped += 1;
                }
            }
            if reaped > 0 {
                eprintln!(
                    "[nucleation-worker] reaped {reaped} orphaned region(s) after client disconnect"
                );
            }
        }
    }
}

/// How long a client may take to authenticate before it is dropped.
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);

/// Most ticks one step request may run. A step cannot be interrupted, so an
/// unbounded count would pin a core until the worker is killed. Clients already
/// loop on the reported `ticks_run`.
const MAX_TICKS_PER_STEP: i64 = 10_000_000;

/// Compare without stopping at the first wrong byte, so response time does not
/// reveal how much of a guessed token is right.
fn token_matches(provided: &str, expected: &str) -> bool {
    provided.len() == expected.len()
        && provided
            .bytes()
            .zip(expected.bytes())
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
}

fn handle_connection(stream: TcpStream, peer: Option<SocketAddr>, state: Arc<WorkerState>) {
    state.active_connections.fetch_add(1, Ordering::Relaxed);
    let mut guard = ConnectionGuard {
        state: Arc::clone(&state),
        owned: Owned::default(),
    };

    let _ = stream.set_nodelay(true);
    let reader_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[nucleation-worker] clone stream error: {e}");
            return;
        }
    };
    let mut reader = BufReader::with_capacity(64 * 1024, reader_stream);
    let mut writer = BufWriter::with_capacity(64 * 1024, stream);

    let mut authed = state.token.is_none();
    if !authed {
        let _ = reader.get_ref().set_read_timeout(Some(AUTH_TIMEOUT));
    }
    let mut req_buf = Vec::with_capacity(64 * 1024);
    let mut resp = Writer::with_capacity(64 * 1024);
    let mut step_buf = vec![0u8; 256 * 1024];

    loop {
        let max_frame = if authed {
            protocol::MAX_FRAME_BYTES
        } else {
            protocol::MAX_UNAUTHED_FRAME_BYTES
        };
        let (opcode, handle) = match protocol::read_frame(&mut reader, &mut req_buf, max_frame) {
            Ok(Some(v)) => v,
            Ok(None) => break,
            Err(e) => {
                eprintln!(
                    "[nucleation-worker] read error from {:?}: {}",
                    peer, e
                );
                break;
            }
        };

        resp.clear();
        // A panicking region must cost its owner one error, not the connection
        // and every other region on it.
        let result: Result<(), String> = catch_unwind(AssertUnwindSafe(|| {
            if opcode == protocol::OP_AUTH {
                let mut r = Reader::new(&req_buf);
                let provided = r.read_string()?;
                if let Some(expected) = &state.token {
                    if !token_matches(&provided, expected) {
                        return Err("invalid worker auth token".into());
                    }
                }
                authed = true;
                let _ = reader.get_ref().set_read_timeout(None);
                resp.write_u32(protocol::PROTOCOL_VERSION);
                return Ok(());
            }

            if !authed && opcode != protocol::OP_PING {
                return Err("authentication required".into());
            }

            let mut r = Reader::new(&req_buf);
            if opcode == protocol::OP_KEEPALIVE {
                let interval = Duration::from_millis(r.read_u32()?.into());
                let _ = reader
                    .get_ref()
                    .set_read_timeout(Some(WorkerState::silence_limit(interval)));
                return Ok(());
            }
            dispatch(
                opcode,
                handle,
                &mut r,
                &mut resp,
                &mut step_buf,
                &state,
                &mut guard.owned,
            )
        }))
        .unwrap_or_else(|panic| {
            Err(format!("worker panic: {}", panic_message(panic.as_ref())))
        });

        let write_res = match result {
            Ok(()) => protocol::write_response(&mut writer, protocol::STATUS_OK, resp.as_bytes()),
            Err(msg) => {
                resp.clear();
                resp.write_string(&msg);
                protocol::write_response(&mut writer, protocol::STATUS_ERR, resp.as_bytes())
            }
        };
        if let Err(e) = write_res {
            eprintln!(
                "[nucleation-worker] write error to {:?}: {}",
                peer, e
            );
            break;
        }
    }
}

fn dispatch(
    opcode: u8,
    handle: u64,
    r: &mut Reader<'_>,
    w: &mut Writer,
    step_buf: &mut Vec<u8>,
    state: &Arc<WorkerState>,
    owned: &mut Owned,
) -> Result<(), String> {
    match opcode {
        protocol::OP_PING => {
            w.write_u32(protocol::PROTOCOL_VERSION);
            w.write_u32(
                std::thread::available_parallelism()
                    .map(|n| n.get() as u32)
                    .unwrap_or(1),
            );
            w.write_u32(state.regions.lock().unwrap().len() as u32);
            w.write_string(&format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH));
            Ok(())
        }
        protocol::OP_STATS => {
            w.write_u32(state.regions.lock().unwrap().len() as u32);
            w.write_u64(state.total_steps.load(Ordering::Relaxed));
            w.write_u64(state.total_sim_ticks.load(Ordering::Relaxed));
            w.write_u32(
                std::thread::available_parallelism()
                    .map(|n| n.get() as u32)
                    .unwrap_or(1),
            );
            w.write_string(&format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH));
            Ok(())
        }

        // ---- Region Lifecycle ----
        protocol::OP_CREATE => {
            state.check_accept_new_region()?;
            let meta = r.read_i32_vec()?;
            if meta.len() < 7 {
                return Err("originSizeDv requires 7 ints".into());
            }
            let origin = Pos::new(meta[0], meta[1], meta[2]);
            let size = (meta[3], meta[4], meta[5]);
            let data_version = meta[6];

            let palette = r.read_string_vec()?;
            let raw_blocks = r.read_i32_vec()?;
            let mut parsed_blocks = Vec::with_capacity(raw_blocks.len() / 4);
            for c in raw_blocks.as_chunks::<4>().0 {
                parsed_blocks.push((Pos::new(c[0], c[1], c[2]), c[3] as usize));
            }
            let raw_bes = r.read_i32_vec()?;
            let mut parsed_bes = Vec::with_capacity(raw_bes.len() / 3);
            for c in raw_bes.as_chunks::<3>().0 {
                parsed_bes.push(Pos::new(c[0], c[1], c[2]));
            }
            let raw_comps = r.read_i32_vec()?;
            let mut parsed_comps = Vec::with_capacity(raw_comps.len() / 4);
            for c in raw_comps.as_chunks::<4>().0 {
                parsed_comps.push((Pos::new(c[0], c[1], c[2]), c[3].clamp(0, 15) as u8));
            }
            let c_headers = r.read_i32_vec()?;
            let c_names = r.read_string_vec()?;
            let c_slots = r.read_i32_vec()?;
            let i_names = r.read_string_vec()?;
            let mut containers = Vec::with_capacity(c_headers.len() / 6);
            let mut slot_cursor = 0usize;
            for h in c_headers.as_chunks::<6>().0 {
                let pos = Pos::new(h[0], h[1], h[2]);
                let block_name = c_names
                    .get(h[3] as usize)
                    .cloned()
                    .ok_or_else(|| format!("invalid container name index {}", h[3]))?;
                let blocked_slots = h[4] as u16;
                let stack_count = h[5].max(0) as usize;
                if stack_count > (c_slots.len() - slot_cursor) / 3 {
                    return Err("container_slots truncated".into());
                }
                let mut stacks = Vec::with_capacity(stack_count);
                for _ in 0..stack_count {
                    let slot = c_slots[slot_cursor] as u8;
                    let count = c_slots[slot_cursor + 1] as u8;
                    let raw_item = i_names
                        .get(c_slots[slot_cursor + 2] as usize)
                        .ok_or_else(|| "invalid item name index".to_string())?;
                    let (item_id, contents) = engine::decode_item_spec(raw_item);
                    slot_cursor += 3;
                    stacks.push(ItemStack {
                        slot,
                        id: item_id,
                        count,
                        contents,
                    });
                }
                containers.push(ContainerSnapshot {
                    pos,
                    block_name,
                    stacks,
                    blocked_slots,
                });
            }
            let raw_ticks = r.read_i32_vec()?;
            let mut parsed_ticks = Vec::with_capacity(raw_ticks.len() / 5);
            for c in raw_ticks.as_chunks::<5>().0 {
                parsed_ticks.push(ScheduledTickSnapshot {
                    pos: Pos::new(c[0], c[1], c[2]),
                    delay: c[3].max(1) as u64,
                    priority: c[4],
                });
            }

            let eng = FabricRegionEngine::from_snapshot(RegionSnapshot {
                origin,
                size,
                data_version,
                palette,
                blocks: parsed_blocks,
                block_entities: parsed_bes,
                comparator_outputs: parsed_comps,
                containers,
                pending_ticks: parsed_ticks,
                entities: Vec::new(),
            })?;
            let id = state.insert_region(eng)?;
            owned.regions.push(id);
            w.write_u64(id);
            Ok(())
        }
        protocol::OP_CREATE_FROM_SNBT => {
            state.check_accept_new_region()?;
            let snbt = r.read_string()?;
            let ox = r.read_i32()?;
            let oy = r.read_i32()?;
            let oz = r.read_i32()?;
            let (eng, dv) = FabricRegionEngine::from_snbt(&snbt, Pos::new(ox, oy, oz))?;
            let (sx, sy, sz) = eng.size();
            let id = state.insert_region(eng)?;
            owned.regions.push(id);
            w.write_i64_slice(&[id as i64, sx as i64, sy as i64, sz as i64, dv as i64]);
            Ok(())
        }
        protocol::OP_DESTROY => {
            state.regions.lock().unwrap().remove(&handle);
            owned.regions.retain(|&id| id != handle);
            Ok(())
        }

        // ---- Hot Stepping & Zero-Overhead Binary Delta Frame ----
        protocol::OP_STEP_INTO_BUFFER => {
            let ticks = r.read_i64()?.clamp(0, MAX_TICKS_PER_STEP) as u64;
            let stop_on_quiescent = r.read_bool()?;
            let drain_deltas = r.read_bool()?;
            let force_full_sync = r.read_bool()?;
            let reg = state.get_region(handle)?;
            let mut eng = reg.lock().unwrap();
            let mut req = eng.step_and_write_buffer(
                ticks,
                stop_on_quiescent,
                drain_deltas,
                force_full_sync,
                step_buf,
            );
            if req > 0 {
                step_buf.resize(req.max(BUFFER_HEADER_BYTES), 0);
                req = eng.step_and_write_buffer(0, false, drain_deltas, force_full_sync, step_buf);
                if req > 0 {
                    return Err(format!("step buffer retry still needed {req} bytes"));
                }
            }
            let ticks_run = i64::from_le_bytes(step_buf[0..8].try_into().unwrap()).max(0) as u64;
            let blk_cnt = i64::from_le_bytes(step_buf[72..80].try_into().unwrap()).max(0) as usize;
            let cmp_cnt = i64::from_le_bytes(step_buf[80..88].try_into().unwrap()).max(0) as usize;
            let inv_cnt = i64::from_le_bytes(step_buf[88..96].try_into().unwrap()).max(0) as usize;
            let used_bytes = BUFFER_HEADER_BYTES + (blk_cnt * 4 + cmp_cnt * 4 + inv_cnt * 6) * 4;
            state.total_steps.fetch_add(1, Ordering::Relaxed);
            state
                .total_sim_ticks
                .fetch_add(ticks_run, Ordering::Relaxed);
            w.write_bytes_raw(&step_buf[..used_bytes]);
            Ok(())
        }
        protocol::OP_STEP => {
            let ticks = r.read_i64()?.clamp(0, MAX_TICKS_PER_STEP) as u64;
            let stop_on_quiescent = r.read_bool()?;
            let reg = state.get_region(handle)?;
            let mut eng = reg.lock().unwrap();
            let st = eng.step(ticks, stop_on_quiescent);
            state.total_steps.fetch_add(1, Ordering::Relaxed);
            state
                .total_sim_ticks
                .fetch_add(st.ticks_run, Ordering::Relaxed);
            w.write_i64_slice(&[
                st.ticks_run as i64,
                i64::from(st.stop_reason),
                i64::from(st.tier),
                st.compiled_compiles as i64,
                st.jit_code_bytes as i64,
                st.elapsed_ns as i64,
                st.total_ticks as i64,
            ]);
            Ok(())
        }
        protocol::OP_SET_VISUAL_SKIP_MASK => {
            let mask = r.read_i32()? as u32;
            state.get_region(handle)?.lock().unwrap().set_visual_skip_mask(mask);
            Ok(())
        }

        // ---- World Edits & Interactions ----
        protocol::OP_USE_BLOCK => {
            let lx = r.read_i32()?;
            let ly = r.read_i32()?;
            let lz = r.read_i32()?;
            state
                .get_region(handle)?
                .lock()
                .unwrap()
                .use_block(Pos::new(lx, ly, lz))
        }
        protocol::OP_SET_BLOCK => {
            let lx = r.read_i32()?;
            let ly = r.read_i32()?;
            let lz = r.read_i32()?;
            let desc = r.read_string()?;
            state
                .get_region(handle)?
                .lock()
                .unwrap()
                .set_block(Pos::new(lx, ly, lz), &desc)
        }
        protocol::OP_SET_BLOCKS_BATCH => {
            let coords = r.read_i32_vec()?;
            let descs = r.read_string_vec()?;
            state
                .get_region(handle)?
                .lock()
                .unwrap()
                .set_blocks_batch(&coords, &descs)
        }
        protocol::OP_APPLY_BLOCKS_BATCH => {
            let coords = r.read_i32_vec()?;
            let descs = r.read_string_vec()?;
            let n = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .apply_block_mutations(&coords, &descs)?;
            w.write_i32(n as i32);
            Ok(())
        }
        protocol::OP_SYNC_CONTAINER => {
            let lx = r.read_i32()?;
            let ly = r.read_i32()?;
            let lz = r.read_i32()?;
            let block_name = r.read_string()?;
            let blocked_slots = r.read_i32()? as u16;
            let slots_counts = r.read_i32_vec()?;
            let item_ids = r.read_string_vec()?;
            let mut stacks = Vec::with_capacity(item_ids.len());
            for (pair, raw_id) in slots_counts.as_chunks::<2>().0.iter().zip(item_ids.iter()) {
                let (id, contents) = engine::decode_item_spec(raw_id);
                stacks.push(ItemStack {
                    slot: pair[0] as u8,
                    count: pair[1] as u8,
                    id,
                    contents,
                });
            }
            let _ = state.get_region(handle)?.lock().unwrap().sync_container(
                Pos::new(lx, ly, lz),
                &block_name,
                stacks,
                blocked_slots,
            );
            Ok(())
        }
        protocol::OP_SET_PLAYER => {
            let u0 = r.read_i32()?;
            let u1 = r.read_i32()?;
            let u2 = r.read_i32()?;
            let u3 = r.read_i32()?;
            let x = r.read_f64()?;
            let y = r.read_f64()?;
            let z = r.read_f64()?;
            let yaw = r.read_f32()?;
            let pitch = r.read_f32()?;
            state
                .get_region(handle)?
                .lock()
                .unwrap()
                .set_player([u0, u1, u2, u3], [x, y, z], yaw, pitch);
            Ok(())
        }
        protocol::OP_SET_PLAYER_LOOK => {
            let u0 = r.read_i32()?;
            let u1 = r.read_i32()?;
            let u2 = r.read_i32()?;
            let u3 = r.read_i32()?;
            let yaw = r.read_f32()?;
            let pitch = r.read_f32()?;
            state
                .get_region(handle)?
                .lock()
                .unwrap()
                .set_player_look([u0, u1, u2, u3], yaw, pitch);
            Ok(())
        }

        // ---- Palette & Metadata Queries ----
        protocol::OP_FETCH_PALETTE_SINCE => {
            let from = r.read_i32()?.max(0) as usize;
            let vals = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .palette_descriptors_since(from);
            w.write_string_slice(&vals);
            Ok(())
        }
        protocol::OP_FETCH_ITEM_PALETTE_SINCE => {
            let from = r.read_i32()?.max(0) as usize;
            let vals = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .item_palette_since(from);
            w.write_string_slice(&vals);
            Ok(())
        }
        protocol::OP_GET_REFUSAL => {
            let reg = state.get_region(handle)?;
            let eng = reg.lock().unwrap();
            w.write_opt_string(eng.refusal());
            Ok(())
        }
        protocol::OP_EXPORT_PENDING_TICKS => {
            let pts = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .export_pending_ticks();
            let mut flat = Vec::with_capacity(pts.len() * 4);
            for (p, delay) in pts {
                flat.push(p.x);
                flat.push(p.y);
                flat.push(p.z);
                flat.push(delay.min(i32::MAX as u64) as i32);
            }
            w.write_i32_slice(&flat);
            Ok(())
        }
        protocol::OP_FETCH_ENTITY_SPECS => {
            let specs = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .export_entity_specs();
            w.write_string_slice(&specs);
            Ok(())
        }
        protocol::OP_FETCH_ENTITIES => {
            let ents = state.get_region(handle)?.lock().unwrap().export_entities();
            w.write_f64_slice(&ents);
            Ok(())
        }
        protocol::OP_FETCH_MOVING_BLOCKS => {
            let mb = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .export_moving_blocks();
            w.write_i32_slice(&mb);
            Ok(())
        }
        protocol::OP_SET_RECORD_BLOCK_EVENTS => {
            let enabled = r.read_bool()?;
            state
                .get_region(handle)?
                .lock()
                .unwrap()
                .set_record_block_events(enabled);
            Ok(())
        }
        protocol::OP_DRAIN_BLOCK_EVENTS => {
            let evs = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .drain_block_events();
            w.write_i32_slice(&evs);
            Ok(())
        }

        // ---- Entity Injection & Boundary Exits ----
        protocol::OP_ADD_CONFINED_MOB => {
            let kind = r.read_string()?;
            let x = r.read_f64()?;
            let y = r.read_f64()?;
            let z = r.read_f64()?;
            let egg_lay = r.read_i32()?;
            let ent = FabricRegionEngine::build_spawned_confined_mob(
                kind,
                [x, y, z],
                if egg_lay >= 0 { Some(egg_lay) } else { None },
            );
            let id = state.get_region(handle)?.lock().unwrap().spawn_entity(&ent)?;
            w.write_i32(id as i32);
            Ok(())
        }
        protocol::OP_ADD_ARROW => {
            let x = r.read_f64()?;
            let y = r.read_f64()?;
            let z = r.read_f64()?;
            let vx = r.read_f64()?;
            let vy = r.read_f64()?;
            let vz = r.read_f64()?;
            let has_owner = r.read_bool()?;
            let u0 = r.read_i32()?;
            let u1 = r.read_i32()?;
            let u2 = r.read_i32()?;
            let u3 = r.read_i32()?;
            let in_ground = r.read_bool()?;
            let in_block = r.read_string()?;
            let life = r.read_i32()?;
            let pickup = r.read_i32()?;
            let damage = r.read_f64()?;
            let left_owner = r.read_bool()?;
            let owner = if has_owner { Some([u0, u1, u2, u3]) } else { None };
            let in_state = if in_block.is_empty() { None } else { Some(in_block) };
            let ent = FabricRegionEngine::build_spawned_arrow(
                [x, y, z],
                [vx, vy, vz],
                owner,
                in_ground,
                in_state,
                life.max(0) as u32,
                pickup as u8,
                damage,
                left_owner,
            );
            state.get_region(handle)?.lock().unwrap().spawn_entity(&ent)?;
            Ok(())
        }
        protocol::OP_ADD_BODY | protocol::OP_ADD_TRACKED_BODY => {
            let kind = r.read_string()?;
            let x = r.read_f64()?;
            let y = r.read_f64()?;
            let z = r.read_f64()?;
            let vx = r.read_f64()?;
            let vy = r.read_f64()?;
            let vz = r.read_f64()?;
            let leashed = r.read_bool()?;
            let ent = FabricRegionEngine::build_spawned_body(
                kind,
                [x, y, z],
                [vx, vy, vz],
                leashed,
                Vec::new(),
            );
            let id = state.get_region(handle)?.lock().unwrap().spawn_entity(&ent)?;
            if opcode == protocol::OP_ADD_TRACKED_BODY {
                w.write_i32(id as i32);
            }
            Ok(())
        }
        protocol::OP_ADD_BODY_WITH_PASSENGERS => {
            let kind = r.read_string()?;
            let x = r.read_f64()?;
            let y = r.read_f64()?;
            let z = r.read_f64()?;
            let vx = r.read_f64()?;
            let vy = r.read_f64()?;
            let vz = r.read_f64()?;
            let leashed = r.read_bool()?;
            let passenger_kinds = r.read_string_vec()?;
            let passengers: Vec<_> = passenger_kinds
                .into_iter()
                .map(|pk| {
                    FabricRegionEngine::build_spawned_body(
                        pk,
                        [x, y, z],
                        [0.0, 0.0, 0.0],
                        false,
                        Vec::new(),
                    )
                })
                .collect();
            let ent = FabricRegionEngine::build_spawned_body(
                kind,
                [x, y, z],
                [vx, vy, vz],
                leashed,
                passengers,
            );
            state.get_region(handle)?.lock().unwrap().spawn_entity(&ent)?;
            Ok(())
        }
        protocol::OP_ADD_MINECART => {
            let kind = r.read_string()?;
            let x = r.read_f64()?;
            let y = r.read_f64()?;
            let z = r.read_f64()?;
            let vx = r.read_f64()?;
            let vy = r.read_f64()?;
            let vz = r.read_f64()?;
            let yaw = r.read_f64()?;
            let no_gravity = r.read_bool()?;
            let on_ground = r.read_bool()?;
            let fuel = r.read_i32()?;
            let push_x = r.read_f64()?;
            let push_z = r.read_f64()?;
            let slots_counts = r.read_i32_vec()?;
            let item_ids = r.read_string_vec()?;
            let passenger_kinds = r.read_string_vec()?;
            let mut stacks = Vec::with_capacity(item_ids.len());
            for (pair, raw_id) in slots_counts.as_chunks::<2>().0.iter().zip(item_ids.iter()) {
                let (id, contents) = engine::decode_item_spec(raw_id);
                stacks.push(ItemStack {
                    slot: pair[0] as u8,
                    count: pair[1] as u8,
                    id,
                    contents,
                });
            }
            let passengers: Vec<_> = passenger_kinds
                .into_iter()
                .map(|pk| {
                    FabricRegionEngine::build_spawned_body(
                        pk,
                        [x, y, z],
                        [0.0, 0.0, 0.0],
                        false,
                        Vec::new(),
                    )
                })
                .collect();
            let ent = if kind.contains("furnace_minecart") {
                FabricRegionEngine::build_spawned_furnace_minecart(
                    [x, y, z],
                    [vx, vy, vz],
                    yaw,
                    fuel.max(0) as u32,
                    [push_x, push_z],
                    no_gravity,
                    on_ground,
                )
            } else {
                FabricRegionEngine::build_spawned_minecart(
                    kind,
                    [x, y, z],
                    [vx, vy, vz],
                    yaw,
                    no_gravity,
                    on_ground,
                    stacks,
                    passengers,
                )
            };
            let id = state.get_region(handle)?.lock().unwrap().spawn_entity(&ent)? as i32;
            w.write_i32(id);
            Ok(())
        }
        protocol::OP_ADD_WIND_CHARGE => {
            let kind = r.read_string()?;
            let x = r.read_f64()?;
            let y = r.read_f64()?;
            let z = r.read_f64()?;
            let vx = r.read_f64()?;
            let vy = r.read_f64()?;
            let vz = r.read_f64()?;
            let accel = r.read_f64()?;
            let has_owner = r.read_bool()?;
            let u0 = r.read_i32()?;
            let u1 = r.read_i32()?;
            let u2 = r.read_i32()?;
            let u3 = r.read_i32()?;
            let owner = if has_owner { Some([u0, u1, u2, u3]) } else { None };
            let ent = FabricRegionEngine::build_spawned_wind_charge(
                kind,
                [x, y, z],
                [vx, vy, vz],
                accel,
                owner,
            );
            state.get_region(handle)?.lock().unwrap().spawn_entity(&ent)?;
            Ok(())
        }
        protocol::OP_ADD_ITEM => {
            let item_id = r.read_string()?;
            let count = r.read_i32()?;
            let x = r.read_f64()?;
            let y = r.read_f64()?;
            let z = r.read_f64()?;
            let vx = r.read_f64()?;
            let vy = r.read_f64()?;
            let vz = r.read_f64()?;
            let pickup_delay = r.read_i32()?;
            let age = r.read_i32()?;
            let on_ground = r.read_bool()?;
            let ent = FabricRegionEngine::build_spawned_item(
                [x, y, z],
                [vx, vy, vz],
                item_id,
                count.clamp(1, 64) as u8,
                pickup_delay.max(0) as u32,
                age.max(0) as u32,
                on_ground,
            );
            state.get_region(handle)?.lock().unwrap().spawn_entity(&ent)?;
            Ok(())
        }
        protocol::OP_DRAIN_EXITED_ITEMS => {
            let v = state.get_region(handle)?.lock().unwrap().drain_exited_items();
            w.write_string_slice(&v);
            Ok(())
        }
        protocol::OP_EXPORT_ALL_ITEMS => {
            let v = state.get_region(handle)?.lock().unwrap().export_all_items();
            w.write_string_slice(&v);
            Ok(())
        }
        protocol::OP_DRAIN_EXITED_MINECARTS => {
            let v = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .drain_exited_minecarts();
            w.write_string_slice(&v);
            Ok(())
        }
        protocol::OP_DRAIN_EXITED_ARROWS => {
            let v = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .drain_exited_arrows();
            w.write_string_slice(&v);
            Ok(())
        }

        // ---- Engine Flags ----
        protocol::OP_SET_JIT_ENABLED => {
            let v = r.read_bool()?;
            state.get_region(handle)?.lock().unwrap().set_jit_enabled(v);
            Ok(())
        }
        protocol::OP_SET_FAST_WIRE => {
            let v = r.read_bool()?;
            state.get_region(handle)?.lock().unwrap().set_fast_wire(v);
            Ok(())
        }
        protocol::OP_SET_AUTOCOMPILE => {
            let v = r.read_bool()?;
            state.get_region(handle)?.lock().unwrap().set_autocompile(v);
            Ok(())
        }
        protocol::OP_SET_PULSE_STRETCH => {
            let v = r.read_bool()?;
            state.get_region(handle)?.lock().unwrap().set_pulse_stretch(v);
            Ok(())
        }
        protocol::OP_SET_RNG_SEED => {
            let seed = r.read_i64()?;
            state.get_region(handle)?.lock().unwrap().set_rng_seed(seed);
            Ok(())
        }

        // ---- Checkpoints & History ----
        protocol::OP_SAVE_CHECKPOINT => {
            let tick = state.get_region(handle)?.lock().unwrap().save_checkpoint();
            w.write_i64(tick as i64);
            Ok(())
        }
        protocol::OP_RESTORE_CHECKPOINT => {
            let tick = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .restore_checkpoint()?;
            w.write_i64(tick as i64);
            Ok(())
        }
        protocol::OP_SET_HISTORY_RECORDING => {
            let enabled = r.read_bool()?;
            let cap = r.read_i32()?.max(0) as usize;
            state
                .get_region(handle)?
                .lock()
                .unwrap()
                .set_history_recording(enabled, state.history_capacity(cap));
            Ok(())
        }
        protocol::OP_CLEAR_HISTORY => {
            state.get_region(handle)?.lock().unwrap().clear_history();
            Ok(())
        }
        protocol::OP_GET_HISTORY_INFO => {
            let info = state.get_region(handle)?.lock().unwrap().history_info();
            w.write_i64_slice(&info);
            Ok(())
        }
        protocol::OP_SCRUB_HISTORY => {
            let target = r.read_i64()?;
            let rel = r.read_bool()?;
            let res = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .scrub_history(target, rel)
                .unwrap_or(-1);
            w.write_i64(res);
            Ok(())
        }

        // ---- Probes & Logic Analyzer ----
        protocol::OP_ADD_PROBE => {
            let lx = r.read_i32()?;
            let ly = r.read_i32()?;
            let lz = r.read_i32()?;
            let ch = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .add_probe(Pos::new(lx, ly, lz))?;
            w.write_i32(ch as i32);
            Ok(())
        }
        protocol::OP_REMOVE_PROBE => {
            let ch = r.read_i32()?.max(0) as u32;
            let ok = state.get_region(handle)?.lock().unwrap().remove_probe(ch);
            w.write_bool(ok);
            Ok(())
        }
        protocol::OP_CLEAR_PROBES => {
            state.get_region(handle)?.lock().unwrap().clear_probes();
            Ok(())
        }
        protocol::OP_SET_PROBE_TRIGGER => {
            let ch = r.read_i32()?.max(0) as u32;
            let single = r.read_bool()?;
            state
                .get_region(handle)?
                .lock()
                .unwrap()
                .set_probe_trigger(ch, single);
            Ok(())
        }
        protocol::OP_SET_PROBE_TRIGGER_EX => {
            let ch = r.read_i32()?.max(0) as u32;
            let mode = r.read_i32()? as u8;
            let threshold = r.read_i32()?.clamp(0, 15) as u8;
            let single = r.read_bool()?;
            state
                .get_region(handle)?
                .lock()
                .unwrap()
                .set_probe_trigger_ex(ch, mode, threshold, single);
            Ok(())
        }
        protocol::OP_REARM_PROBE_TRIGGER => {
            state.get_region(handle)?.lock().unwrap().rearm_probe_trigger();
            Ok(())
        }
        protocol::OP_FETCH_PROBES => {
            let packed = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .fetch_probes_packed();
            w.write_i32_slice(&packed);
            Ok(())
        }
        protocol::OP_EXPORT_PROBES_VCD => {
            let name = r.read_string()?;
            let labels = r.read_string_vec()?;
            let vcd = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .export_probes_vcd(&name, &labels);
            w.write_string(&vcd);
            Ok(())
        }

        // ---- Activity Voxels & Dynamic Bounds ----
        protocol::OP_SET_ACTIVITY_TRACKING => {
            let en = r.read_bool()?;
            state
                .get_region(handle)?
                .lock()
                .unwrap()
                .set_activity_tracking(en);
            Ok(())
        }
        protocol::OP_FETCH_ACTIVITY_VOXELS => {
            let mode = r.read_i32()? as u8;
            let max = r.read_i32()?.max(0) as usize;
            let v = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .fetch_activity_voxels(mode, max);
            w.write_i32_slice(&v);
            Ok(())
        }
        protocol::OP_SET_SIM_BOUNDS => {
            let min = Pos::new(r.read_i32()?, r.read_i32()?, r.read_i32()?);
            let max = Pos::new(r.read_i32()?, r.read_i32()?, r.read_i32()?);
            let ok = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .set_sim_bounds(min, max)
                .is_ok();
            w.write_bool(ok);
            Ok(())
        }
        protocol::OP_INGEST_HOST_BLOCK_QUIET => {
            let pos = Pos::new(r.read_i32()?, r.read_i32()?, r.read_i32()?);
            let desc = r.read_string()?;
            state
                .get_region(handle)?
                .lock()
                .unwrap()
                .ingest_host_block_quiet(pos, &desc);
            Ok(())
        }
        protocol::OP_GET_ACTIVITY_BOUNDS => {
            let bounds = state.get_region(handle)?.lock().unwrap().activity_bounds();
            match bounds {
                Some(b) => {
                    w.write_bool(true);
                    w.write_i32_slice(&b);
                }
                None => w.write_bool(false),
            }
            Ok(())
        }
        protocol::OP_IS_BOX_EMPTY => {
            let min = Pos::new(r.read_i32()?, r.read_i32()?, r.read_i32()?);
            let max = Pos::new(r.read_i32()?, r.read_i32()?, r.read_i32()?);
            let empty = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .is_box_empty(min, max);
            w.write_bool(empty);
            Ok(())
        }

        // ---- Remote Multi-Core Fuzz & Genetic Evolve ----
        protocol::OP_EXPORT_FUZZ_SNAPSHOT => {
            let snap = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .export_fuzz_snapshot();
            let id = state.alloc_id();
            state.fuzz_snaps.lock().unwrap().insert(id, Arc::new(snap));
            owned.fuzz_snaps.push(id);
            w.write_u64(id);
            Ok(())
        }
        protocol::OP_FREE_FUZZ_SNAPSHOT => {
            state.fuzz_snaps.lock().unwrap().remove(&handle);
            owned.fuzz_snaps.retain(|&id| id != handle);
            Ok(())
        }
        protocol::OP_RUN_FUZZ_SNAPSHOT => {
            let snap = state
                .fuzz_snaps
                .lock()
                .unwrap()
                .get(&handle)
                .cloned()
                .ok_or_else(|| format!("unknown fuzz snapshot {handle}"))?;
            let preset = r.read_string()?;
            let seeds = r.read_i32()?.max(1) as usize;
            let seed_start = r.read_i64()?;
            let ox = r.read_i32()?;
            let oy = r.read_i32()?;
            let oz = r.read_i32()?;
            let spam_delays: Vec<u64> = r
                .read_i32_vec()?
                .into_iter()
                .map(|d| d.max(1) as u64)
                .collect();
            let has_in = r.read_bool()?;
            let in_x = r.read_i32()?;
            let in_y = r.read_i32()?;
            let in_z = r.read_i32()?;
            let uses = r.read_i32()?.max(1) as usize;
            let dwell = r.read_i64()?.max(1) as u64;
            let ticks = r.read_i64()?.max(1) as u64;
            let stop_first = r.read_bool()?;
            let req = FuzzRequest {
                preset,
                seeds,
                seed_start,
                origin_span: [ox, oy, oz],
                spam_delays,
                input_local: if has_in { Some([in_x, in_y, in_z]) } else { None },
                uses,
                dwell,
                ticks,
                stop_first,
            };
            let json = snap.run_fuzz_json(&req);
            w.write_string(&json);
            Ok(())
        }
        protocol::OP_EXPORT_EVOLVE_SNAPSHOT => {
            let snap = state
                .get_region(handle)?
                .lock()
                .unwrap()
                .export_evolve_snapshot();
            let id = state.alloc_id();
            state
                .evolve_snaps
                .lock()
                .unwrap()
                .insert(id, Arc::new(snap));
            owned.evolve_snaps.push(id);
            w.write_u64(id);
            Ok(())
        }
        protocol::OP_FREE_EVOLVE_SNAPSHOT => {
            state.evolve_snaps.lock().unwrap().remove(&handle);
            owned.evolve_snaps.retain(|&id| id != handle);
            Ok(())
        }
        protocol::OP_RUN_EVOLVE_SNAPSHOT => {
            let snap = state
                .evolve_snaps
                .lock()
                .unwrap()
                .get(&handle)
                .cloned()
                .ok_or_else(|| format!("unknown evolve snapshot {handle}"))?;
            let preset = r.read_string()?;
            let generations = r.read_i32()?.max(1) as usize;
            let population = r.read_i32()?.max(4) as usize;
            let seed = r.read_i64()? as u64;
            let has_in = r.read_bool()?;
            let in_x = r.read_i32()?;
            let in_y = r.read_i32()?;
            let in_z = r.read_i32()?;
            let req = EvolveRequest {
                preset,
                generations,
                population,
                seed,
                input_local: if has_in { Some([in_x, in_y, in_z]) } else { None },
            };
            let json = snap.run_evolve_json(&req);
            w.write_string(&json);
            Ok(())
        }

        _ => Err(format!("unknown opcode 0x{opcode:02x}")),
    }
}
