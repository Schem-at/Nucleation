//! Compact little-endian framed binary RPC wire format between Java
//! (`RemoteWorkerBackend`) and Rust (`nucleation-worker`).
//!
//! Frame layout (request):
//!   [u32 payload_len_le][u8 opcode][u64 handle_le][payload bytes...]
//!
//! Frame layout (response):
//!   [u32 payload_len_le][u8 status (0=OK, 1=ERR)][payload bytes...]

use std::io::{self, Read, Write};

pub const PROTOCOL_VERSION: u32 = 1;

pub const STATUS_OK: u8 = 0;
pub const STATUS_ERR: u8 = 1;

// Control / handshake
pub const OP_PING: u8 = 0x01;
pub const OP_AUTH: u8 = 0x02;
pub const OP_STATS: u8 = 0x03;
/// Body: `u32` milliseconds between heartbeats. Once a client has sent one, a
/// connection that then falls silent is closed and its regions are freed.
pub const OP_KEEPALIVE: u8 = 0x04;

// Region lifecycle
pub const OP_CREATE: u8 = 0x10;
pub const OP_CREATE_FROM_SNBT: u8 = 0x11;
pub const OP_DESTROY: u8 = 0x12;

// Hot stepping & delta draining
pub const OP_STEP_INTO_BUFFER: u8 = 0x20;
pub const OP_STEP: u8 = 0x21;
pub const OP_SET_VISUAL_SKIP_MASK: u8 = 0x22;

// World edits & player interactions
pub const OP_USE_BLOCK: u8 = 0x30;
pub const OP_SET_BLOCK: u8 = 0x31;
pub const OP_SET_BLOCKS_BATCH: u8 = 0x32;
pub const OP_APPLY_BLOCKS_BATCH: u8 = 0x33;
pub const OP_SYNC_CONTAINER: u8 = 0x34;
pub const OP_SET_PLAYER: u8 = 0x35;
pub const OP_SET_PLAYER_LOOK: u8 = 0x36;

// Palette & metadata queries
pub const OP_FETCH_PALETTE_SINCE: u8 = 0x40;
pub const OP_FETCH_ITEM_PALETTE_SINCE: u8 = 0x41;
pub const OP_GET_REFUSAL: u8 = 0x42;
pub const OP_EXPORT_PENDING_TICKS: u8 = 0x43;
pub const OP_FETCH_ENTITY_SPECS: u8 = 0x44;
pub const OP_FETCH_ENTITIES: u8 = 0x45;
pub const OP_FETCH_MOVING_BLOCKS: u8 = 0x46;
pub const OP_SET_RECORD_BLOCK_EVENTS: u8 = 0x47;
pub const OP_DRAIN_BLOCK_EVENTS: u8 = 0x48;

// Entity injection & boundary exits
pub const OP_ADD_CONFINED_MOB: u8 = 0x50;
pub const OP_ADD_ARROW: u8 = 0x51;
pub const OP_ADD_BODY: u8 = 0x52;
pub const OP_ADD_TRACKED_BODY: u8 = 0x53;
pub const OP_ADD_MINECART: u8 = 0x54;
pub const OP_ADD_BODY_WITH_PASSENGERS: u8 = 0x55;
pub const OP_ADD_WIND_CHARGE: u8 = 0x56;
pub const OP_ADD_ITEM: u8 = 0x57;
pub const OP_DRAIN_EXITED_ITEMS: u8 = 0x58;
pub const OP_EXPORT_ALL_ITEMS: u8 = 0x59;
pub const OP_DRAIN_EXITED_MINECARTS: u8 = 0x5A;
pub const OP_DRAIN_EXITED_ARROWS: u8 = 0x5B;

// Engine flags
pub const OP_SET_JIT_ENABLED: u8 = 0x60;
pub const OP_SET_FAST_WIRE: u8 = 0x61;
pub const OP_SET_AUTOCOMPILE: u8 = 0x62;
pub const OP_SET_PULSE_STRETCH: u8 = 0x63;
pub const OP_SET_RNG_SEED: u8 = 0x64;

// Checkpoints & time-travel history
pub const OP_SAVE_CHECKPOINT: u8 = 0x70;
pub const OP_RESTORE_CHECKPOINT: u8 = 0x71;
pub const OP_SET_HISTORY_RECORDING: u8 = 0x72;
pub const OP_CLEAR_HISTORY: u8 = 0x73;
pub const OP_GET_HISTORY_INFO: u8 = 0x74;
pub const OP_SCRUB_HISTORY: u8 = 0x75;

// Multimeter probes & logic analyzer
pub const OP_ADD_PROBE: u8 = 0x80;
pub const OP_REMOVE_PROBE: u8 = 0x81;
pub const OP_CLEAR_PROBES: u8 = 0x82;
pub const OP_SET_PROBE_TRIGGER: u8 = 0x83;
pub const OP_SET_PROBE_TRIGGER_EX: u8 = 0x84;
pub const OP_REARM_PROBE_TRIGGER: u8 = 0x85;
pub const OP_FETCH_PROBES: u8 = 0x86;
pub const OP_EXPORT_PROBES_VCD: u8 = 0x87;

// Activity voxels & dynamic auto-follow bounds
pub const OP_SET_ACTIVITY_TRACKING: u8 = 0x90;
pub const OP_FETCH_ACTIVITY_VOXELS: u8 = 0x91;
pub const OP_SET_SIM_BOUNDS: u8 = 0x92;
pub const OP_INGEST_HOST_BLOCK_QUIET: u8 = 0x93;
pub const OP_GET_ACTIVITY_BOUNDS: u8 = 0x94;
pub const OP_IS_BOX_EMPTY: u8 = 0x95;

// Off-thread Fuzz & Genetic Evolve snapshots
pub const OP_EXPORT_FUZZ_SNAPSHOT: u8 = 0xA0;
pub const OP_FREE_FUZZ_SNAPSHOT: u8 = 0xA1;
pub const OP_RUN_FUZZ_SNAPSHOT: u8 = 0xA2;
pub const OP_EXPORT_EVOLVE_SNAPSHOT: u8 = 0xA3;
pub const OP_FREE_EVOLVE_SNAPSHOT: u8 = 0xA4;
pub const OP_RUN_EVOLVE_SNAPSHOT: u8 = 0xA5;

/// Largest frame accepted before a client has authenticated. Only the token and
/// a ping are legal then, and neither needs more.
pub const MAX_UNAUTHED_FRAME_BYTES: usize = 64 * 1024;

/// Max allowed RPC frame size (128 MiB safety guard).
pub const MAX_FRAME_BYTES: usize = 128 * 1024 * 1024;

pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if n > self.remaining() {
            return Err(format!(
                "truncated frame: need {} bytes at offset {}, len {}",
                n,
                self.pos,
                self.buf.len()
            ));
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    pub fn read_u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    pub fn read_bool(&mut self) -> Result<bool, String> {
        Ok(self.read_u8()? != 0)
    }

    pub fn read_i32(&mut self) -> Result<i32, String> {
        let b = self.take(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn read_u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn read_i64(&mut self) -> Result<i64, String> {
        let b = self.take(8)?;
        Ok(i64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    pub fn read_f32(&mut self) -> Result<f32, String> {
        let b = self.take(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn read_f64(&mut self) -> Result<f64, String> {
        let b = self.take(8)?;
        Ok(f64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    pub fn read_string(&mut self) -> Result<String, String> {
        let len = self.read_u32()? as usize;
        let b = self.take(len)?;
        String::from_utf8(b.to_vec()).map_err(|e| format!("invalid utf-8: {e}"))
    }

    pub fn read_i32_vec(&mut self) -> Result<Vec<i32>, String> {
        let n = self.read_u32()? as usize;
        let b = self.take(n.checked_mul(4).ok_or("i32 vec overflow")?)?;
        let mut out = Vec::with_capacity(n);
        for c in b.as_chunks::<4>().0 {
            out.push(i32::from_le_bytes([c[0], c[1], c[2], c[3]]));
        }
        Ok(out)
    }

    pub fn read_string_vec(&mut self) -> Result<Vec<String>, String> {
        let n = self.read_u32()? as usize;
        // Each string costs at least its 4-byte length, so a larger count is a
        // lie; reserving it would abort the worker on a failed allocation.
        if n > self.remaining() / 4 {
            return Err(format!("string count {n} exceeds the frame"));
        }
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.read_string()?);
        }
        Ok(out)
    }
}

pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    pub fn clear(&mut self) {
        self.buf.clear();
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    #[allow(dead_code)]
    pub fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn write_bool(&mut self, v: bool) {
        self.buf.push(if v { 1 } else { 0 });
    }

    pub fn write_i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[allow(dead_code)]
    pub fn write_f64(&mut self, v: f64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_bytes_raw(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    pub fn write_string(&mut self, s: &str) {
        let b = s.as_bytes();
        self.write_u32(b.len() as u32);
        self.buf.extend_from_slice(b);
    }

    pub fn write_opt_string(&mut self, s: Option<&str>) {
        match s {
            Some(v) => {
                self.write_bool(true);
                self.write_string(v);
            }
            None => self.write_bool(false),
        }
    }

    pub fn write_i32_slice(&mut self, vals: &[i32]) {
        self.write_u32(vals.len() as u32);
        self.buf.reserve(vals.len() * 4);
        for &v in vals {
            self.buf.extend_from_slice(&v.to_le_bytes());
        }
    }

    pub fn write_i64_slice(&mut self, vals: &[i64]) {
        self.write_u32(vals.len() as u32);
        self.buf.reserve(vals.len() * 8);
        for &v in vals {
            self.buf.extend_from_slice(&v.to_le_bytes());
        }
    }

    pub fn write_f64_slice(&mut self, vals: &[f64]) {
        self.write_u32(vals.len() as u32);
        self.buf.reserve(vals.len() * 8);
        for &v in vals {
            self.buf.extend_from_slice(&v.to_le_bytes());
        }
    }

    pub fn write_string_slice(&mut self, vals: &[String]) {
        self.write_u32(vals.len() as u32);
        for s in vals {
            self.write_string(s);
        }
    }
}

pub fn read_frame<R: Read>(
    r: &mut R,
    scratch: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<Option<(u8, u64)>> {
    let mut len_buf = [0u8; 4];
    match r.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let payload_len = u32::from_le_bytes(len_buf) as usize;
    if !(9..=max_bytes).contains(&payload_len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid frame length {payload_len}"),
        ));
    }
    let mut hdr = [0u8; 9];
    r.read_exact(&mut hdr)?;
    let opcode = hdr[0];
    let handle = u64::from_le_bytes([
        hdr[1], hdr[2], hdr[3], hdr[4], hdr[5], hdr[6], hdr[7], hdr[8],
    ]);
    let body_len = payload_len - 9;
    // Grow as bytes arrive rather than trusting the claimed length up front.
    scratch.clear();
    if r.take(body_len as u64).read_to_end(scratch)? != body_len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Some((opcode, handle)))
}

pub fn write_response<W: Write>(w: &mut W, status: u8, payload: &[u8]) -> io::Result<()> {
    let total_len = (1 + payload.len()) as u32;
    w.write_all(&total_len.to_le_bytes())?;
    w.write_all(&[status])?;
    if !payload.is_empty() {
        w.write_all(payload)?;
    }
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn huge_counts_are_errors_not_allocations() {
        let count = u32::MAX.to_le_bytes();
        assert!(Reader::new(&count).read_string_vec().is_err());
        assert!(Reader::new(&count).read_i32_vec().is_err());
        assert!(Reader::new(&count).read_string().is_err());
    }

    #[test]
    fn read_frame_rejects_oversized_and_truncated_frames() {
        let mut scratch = Vec::new();
        let mut frame = (MAX_UNAUTHED_FRAME_BYTES as u32 + 1).to_le_bytes().to_vec();
        frame.extend([0; 32]);
        let res = read_frame(&mut frame.as_slice(), &mut scratch, MAX_UNAUTHED_FRAME_BYTES);
        assert_eq!(res.unwrap_err().kind(), io::ErrorKind::InvalidData);

        let mut frame = 100u32.to_le_bytes().to_vec();
        frame.extend([0; 32]);
        let res = read_frame(&mut frame.as_slice(), &mut scratch, MAX_FRAME_BYTES);
        assert_eq!(res.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }
}
