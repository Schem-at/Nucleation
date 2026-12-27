//! Chunked layout: 16³ chunks, each either one value or 4096 cells. Used
//! for storage boxes too large to hold densely; never-written space and
//! solid fills cost one value per chunk. The grid is anchored at `origin`
//! and grows by whole chunks, so growing never moves a cell.

use crate::bounding_box::BoundingBox;
use std::borrow::Cow;
use std::sync::Arc;

const SHIFT: i64 = 4;
const SIDE: usize = 16;
const MASK: usize = SIDE - 1;
const CELLS: usize = SIDE * SIDE * SIDE;

#[derive(Debug, Clone)]
enum Chunk {
    // Snapshots share immutable payloads until the first edit of this chunk.
    /// Every cell holds the value.
    Uniform(u32),
    /// 4-bit packed palette indices (2 KiB: low nibble = even cell, high nibble = odd cell).
    Nibbles(Arc<[u8; CELLS / 2]>),
    /// 8-bit palette indices (4 KiB).
    Bytes(Arc<[u8; CELLS]>),
    /// Full 32-bit palette indices (16 KiB).
    Cells(Arc<[u32; CELLS]>),
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub(crate) enum ChunkRef {
    Uniform(u32),
    NonUniform,
}

/// Borrowed or unpacked-on-stack row segment (zero heap allocation).
#[derive(Clone, Copy)]
pub(crate) enum RowSeg<'a> {
    Borrowed(&'a [u32]),
    Inline { buf: [u32; SIDE], len: usize },
}

impl std::ops::Deref for RowSeg<'_> {
    type Target = [u32];

    #[inline(always)]
    fn deref(&self) -> &[u32] {
        match self {
            RowSeg::Borrowed(s) => s,
            RowSeg::Inline { buf, len } => &buf[..*len],
        }
    }
}

fn try_alloc_nibbles(fill: u8) -> Result<Box<[u8; CELLS / 2]>, String> {
    if fill > 15 {
        return Err(format!(
            "Cannot represent fill value {fill} in 4-bit 16x16x16 chunk without truncation"
        ));
    }
    let byte = fill | (fill << 4);
    let mut vec = Vec::new();
    vec.try_reserve_exact(CELLS / 2)
        .map_err(|e| format!("Cannot allocate 4-bit 16x16x16 chunk: {e}"))?;
    vec.resize(CELLS / 2, byte);
    vec.into_boxed_slice()
        .try_into()
        .map_err(|_| "Chunk length mismatch".to_string())
}

fn try_alloc_bytes(fill: u8) -> Result<Box<[u8; CELLS]>, String> {
    let mut vec = Vec::new();
    vec.try_reserve_exact(CELLS)
        .map_err(|e| format!("Cannot allocate 8-bit 16x16x16 chunk: {e}"))?;
    vec.resize(CELLS, fill);
    vec.into_boxed_slice()
        .try_into()
        .map_err(|_| "Chunk length mismatch".to_string())
}

fn try_alloc_cells(fill: u32) -> Result<Box<[u32; CELLS]>, String> {
    let mut vec = Vec::new();
    vec.try_reserve_exact(CELLS)
        .map_err(|e| format!("Cannot allocate 32-bit 16x16x16 chunk: {e}"))?;
    vec.resize(CELLS, fill);
    vec.into_boxed_slice()
        .try_into()
        .map_err(|_| "Chunk length mismatch".to_string())
}

impl Chunk {
    #[inline(always)]
    fn uniform(value: u32) -> Self {
        Chunk::Uniform(value)
    }

    /// Compact a 16³ cell array into the narrowest representation (`Uniform`,
    /// 4-bit `Nibbles`, 8-bit `Bytes`, or 32-bit `Cells`).
    fn from_cells_array(cells: Box<[u32; CELLS]>) -> Self {
        let first = cells[0];
        let mut all_same = true;
        let mut max_val = first;
        for &v in cells.iter() {
            if v != first {
                all_same = false;
            }
            if v > max_val {
                max_val = v;
            }
        }
        if all_same {
            return Chunk::Uniform(first);
        }
        if max_val <= 15 {
            if let Ok(mut nibs) = try_alloc_nibbles(0) {
                for (i, pair) in cells.as_chunks::<2>().0.iter().enumerate() {
                    nibs[i] = (pair[0] as u8) | ((pair[1] as u8) << 4);
                }
                return Chunk::Nibbles(nibs.into());
            }
        } else if max_val <= 255 {
            if let Ok(mut bytes) = try_alloc_bytes(0) {
                for (dst, &src) in bytes.iter_mut().zip(cells.iter()) {
                    *dst = src as u8;
                }
                return Chunk::Bytes(bytes.into());
            }
        }
        Chunk::Cells(cells.into())
    }

    #[allow(dead_code)]
    #[inline(always)]
    fn as_ref(&self) -> ChunkRef {
        match self {
            Chunk::Uniform(v) => ChunkRef::Uniform(*v),
            Chunk::Nibbles(_) | Chunk::Bytes(_) | Chunk::Cells(_) => ChunkRef::NonUniform,
        }
    }

    #[inline(always)]
    fn get(&self, local: usize) -> u32 {
        match self {
            Chunk::Uniform(v) => *v,
            Chunk::Nibbles(nibs) => {
                let b = nibs[local >> 1];
                if (local & 1) == 0 {
                    (b & 0x0f) as u32
                } else {
                    (b >> 4) as u32
                }
            }
            Chunk::Bytes(bytes) => bytes[local] as u32,
            Chunk::Cells(cells) => cells[local],
        }
    }

    #[inline(always)]
    fn row_seg(&self, row: usize, offset: usize, len: usize) -> RowSeg<'_> {
        match self {
            Chunk::Uniform(v) => RowSeg::Inline {
                buf: [*v; SIDE],
                len,
            },
            Chunk::Nibbles(nibs) => {
                let mut buf = [0u32; SIDE];
                let base = row * SIDE + offset;
                if (base & 1) == 0 && (len & 1) == 0 {
                    let mut out = 0;
                    for &b in &nibs[base >> 1..(base + len) >> 1] {
                        buf[out] = (b & 0x0f) as u32;
                        buf[out + 1] = (b >> 4) as u32;
                        out += 2;
                    }
                } else {
                    for (i, cell) in buf[..len].iter_mut().enumerate() {
                        let idx = base + i;
                        let b = nibs[idx >> 1];
                        *cell = if (idx & 1) == 0 {
                            (b & 0x0f) as u32
                        } else {
                            (b >> 4) as u32
                        };
                    }
                }
                RowSeg::Inline { buf, len }
            }
            Chunk::Bytes(bytes) => {
                let mut buf = [0u32; SIDE];
                let src = &bytes[row * SIDE + offset..row * SIDE + offset + len];
                for (d, &s) in buf[..len].iter_mut().zip(src) {
                    *d = s as u32;
                }
                RowSeg::Inline { buf, len }
            }
            Chunk::Cells(cells) => {
                RowSeg::Borrowed(&cells[row * SIDE + offset..row * SIDE + offset + len])
            }
        }
    }

    fn upgrade_to_bytes(&mut self) -> Result<&mut [u8; CELLS], String> {
        match self {
            Chunk::Uniform(fill) => {
                let byte = u8::try_from(*fill).map_err(|_| {
                    format!("Cannot upgrade Uniform({fill}) to 8-bit chunk without truncation")
                })?;
                let boxed = try_alloc_bytes(byte)?;
                *self = Chunk::Bytes(boxed.into());
            }
            Chunk::Nibbles(nibs) => {
                let mut boxed = try_alloc_bytes(0)?;
                for (i, &b) in nibs.iter().enumerate() {
                    boxed[i * 2] = b & 0x0f;
                    boxed[i * 2 + 1] = b >> 4;
                }
                *self = Chunk::Bytes(boxed.into());
            }
            Chunk::Bytes(_) => {}
            Chunk::Cells(_) => unreachable!("cannot downgrade Cells to Bytes"),
        }
        match self {
            Chunk::Bytes(bytes) => Ok(Arc::make_mut(bytes)),
            _ => unreachable!(),
        }
    }

    fn try_cells_mut(&mut self) -> Result<&mut [u32; CELLS], String> {
        match self {
            Chunk::Uniform(fill) => {
                let boxed = try_alloc_cells(*fill)?;
                *self = Chunk::Cells(boxed.into());
            }
            Chunk::Nibbles(nibs) => {
                let mut boxed = try_alloc_cells(0)?;
                for (i, &b) in nibs.iter().enumerate() {
                    boxed[i * 2] = (b & 0x0f) as u32;
                    boxed[i * 2 + 1] = (b >> 4) as u32;
                }
                *self = Chunk::Cells(boxed.into());
            }
            Chunk::Bytes(bytes) => {
                let mut boxed = try_alloc_cells(0)?;
                for (dst, &src) in boxed.iter_mut().zip(bytes.iter()) {
                    *dst = src as u32;
                }
                *self = Chunk::Cells(boxed.into());
            }
            Chunk::Cells(_) => {}
        }
        match self {
            Chunk::Cells(cells) => Ok(Arc::make_mut(cells)),
            _ => unreachable!(),
        }
    }

    fn cells_mut(&mut self) -> &mut [u32; CELLS] {
        self.try_cells_mut()
            .expect("out of memory upgrading 16x16x16 chunk")
    }

    /// Write a contiguous row segment `seg` starting at `row_idx * 16 + offset`,
    /// keeping the narrowest chunk representation (`Nibbles` <= 15, `Bytes` <= 255, else `Cells`).
    fn try_write_row_seg(&mut self, row_idx: usize, offset: usize, seg: &[u32]) -> Result<(), String> {
        let seg_max = seg.iter().copied().max().unwrap_or(0);
        let start = row_idx * SIDE + offset;

        if let Chunk::Uniform(fill) = *self {
            let max_v = fill.max(seg_max);
            if max_v <= 15 {
                *self = Chunk::Nibbles(try_alloc_nibbles(fill as u8)?.into());
            } else if max_v <= 255 {
                *self = Chunk::Bytes(try_alloc_bytes(fill as u8)?.into());
            } else {
                *self = Chunk::Cells(try_alloc_cells(fill)?.into());
            }
        } else if matches!(self, Chunk::Nibbles(_)) && seg_max > 15 {
            if seg_max <= 255 {
                self.upgrade_to_bytes()?;
            } else {
                self.try_cells_mut()?;
            }
        } else if matches!(self, Chunk::Bytes(_)) && seg_max > 255 {
            self.try_cells_mut()?;
        }

        match self {
            Chunk::Uniform(_) => unreachable!(),
            Chunk::Nibbles(nibs) => {
                let nibs = Arc::make_mut(nibs);
                if (start & 1) == 0 && (seg.len() & 1) == 0 {
                    let base = start >> 1;
                    for (i, pair) in seg.as_chunks::<2>().0.iter().enumerate() {
                        nibs[base + i] = (pair[0] as u8) | ((pair[1] as u8) << 4);
                    }
                } else {
                    for (i, &v) in seg.iter().enumerate() {
                        let idx = start + i;
                        let b = &mut nibs[idx >> 1];
                        if (idx & 1) == 0 {
                            *b = (*b & 0xf0) | (v as u8);
                        } else {
                            *b = (*b & 0x0f) | ((v as u8) << 4);
                        }
                    }
                }
            }
            Chunk::Bytes(bytes) => {
                for (dst, &v) in Arc::make_mut(bytes)[start..start + seg.len()].iter_mut().zip(seg) {
                    *dst = v as u8;
                }
            }
            Chunk::Cells(cells) => {
                Arc::make_mut(cells)[start..start + seg.len()].copy_from_slice(seg);
            }
        }
        Ok(())
    }

    #[inline]
    fn set_cell(&mut self, local: usize, value: u32) -> u32 {
        match self {
            Chunk::Uniform(fill) => {
                let prev = *fill;
                if prev == value {
                    return prev;
                }
                let max_v = prev.max(value);
                if max_v <= 15 {
                    let mut nibs = try_alloc_nibbles(prev as u8)
                        .expect("out of memory allocating 4-bit chunk");
                    let b = &mut nibs[local >> 1];
                    if (local & 1) == 0 {
                        *b = (*b & 0xf0) | (value as u8);
                    } else {
                        *b = (*b & 0x0f) | ((value as u8) << 4);
                    }
                    *self = Chunk::Nibbles(nibs.into());
                } else if max_v <= 255 {
                    let mut bytes = try_alloc_bytes(prev as u8)
                        .expect("out of memory allocating 8-bit chunk");
                    bytes[local] = value as u8;
                    *self = Chunk::Bytes(bytes.into());
                } else {
                    let mut cells = try_alloc_cells(prev).expect("out of memory allocating 32-bit chunk");
                    cells[local] = value;
                    *self = Chunk::Cells(cells.into());
                }
                prev
            }
            Chunk::Nibbles(nibs) => {
                let b = &mut Arc::make_mut(nibs)[local >> 1];
                let prev = if (local & 1) == 0 {
                    (*b & 0x0f) as u32
                } else {
                    (*b >> 4) as u32
                };
                if value <= 15 {
                    if (local & 1) == 0 {
                        *b = (*b & 0xf0) | (value as u8);
                    } else {
                        *b = (*b & 0x0f) | ((value as u8) << 4);
                    }
                } else if value <= 255 {
                    let bytes = self.upgrade_to_bytes().expect("out of memory upgrading chunk");
                    bytes[local] = value as u8;
                } else {
                    self.cells_mut()[local] = value;
                }
                prev
            }
            Chunk::Bytes(bytes) => {
                let prev = bytes[local] as u32;
                if value <= 255 {
                    Arc::make_mut(bytes)[local] = value as u8;
                } else {
                    self.cells_mut()[local] = value;
                }
                prev
            }
            Chunk::Cells(cells) => std::mem::replace(&mut Arc::make_mut(cells)[local], value),
        }
    }

    fn count_matching(&self, target: u32) -> i64 {
        match self {
            Chunk::Uniform(v) => {
                if *v == target {
                    CELLS as i64
                } else {
                    0
                }
            }
            Chunk::Nibbles(nibs) => {
                if target > 15 {
                    return 0;
                }
                let t = target as u8;
                let mut count = 0i64;
                for &b in nibs.iter() {
                    if (b & 0x0f) == t {
                        count += 1;
                    }
                    if (b >> 4) == t {
                        count += 1;
                    }
                }
                count
            }
            Chunk::Bytes(bytes) => {
                if target > 255 {
                    return 0;
                }
                let t = target as u8;
                bytes.iter().filter(|&&c| c == t).count() as i64
            }
            Chunk::Cells(cells) => cells.iter().filter(|&&c| c == target).count() as i64,
        }
    }

    fn uniform_value(&self) -> Option<u32> {
        match self {
            Chunk::Uniform(v) => Some(*v),
            Chunk::Nibbles(_) | Chunk::Bytes(_) | Chunk::Cells(_) => None,
        }
    }
}

/// Chunk index and in-chunk cell index of a cell `local` cells from the grid
/// origin, in a grid `dims` chunks wide (x, y, z).
#[inline(always)]
fn locate((lx, ly, lz): (usize, usize, usize), (nx, _, nz): (usize, usize, usize)) -> (usize, usize) {
    let chunk = ((ly >> SHIFT) * nz + (lz >> SHIFT)) * nx + (lx >> SHIFT);
    let cell = ((ly & MASK) << 8) | ((lz & MASK) << 4) | (lx & MASK);
    (chunk, cell)
}

fn chunks_for(cells: i64) -> usize {
    ((cells + SIDE as i64 - 1) >> SHIFT) as usize
}

/// Segments of one row, one per chunk.
pub(crate) struct ChunkRow<'a> {
    chunks: &'a [Chunk],
    chunk: usize,
    row: usize,
    offset: usize,
    x: i32,
    x1: i32,
}

impl<'a> Iterator for ChunkRow<'a> {
    type Item = (i32, RowSeg<'a>);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.x > self.x1 {
            return None;
        }
        let len = (SIDE - self.offset).min((self.x1 - self.x) as usize + 1);
        let cells = self.chunks[self.chunk].row_seg(self.row, self.offset, len);
        let start = self.x;
        self.x += len as i32;
        self.chunk += 1;
        self.offset = 0;
        Some((start, cells))
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Chunked {
    bounds: BoundingBox,
    background: u32,
    /// World position of the grid's first cell; at or below `bounds.min`.
    origin: (i32, i32, i32),
    /// Grid size in chunks (x, y, z).
    dims: (usize, usize, usize),
    /// Chunks y-major, then z, then x.
    chunks: Vec<Chunk>,
}

impl Chunked {
    /// Storage over `bounds`, every cell `background`.
    pub(super) fn new(bounds: BoundingBox, background: u32) -> Result<Self, String> {
        let (w, h, l) = bounds.get_dimensions();
        let dims = (chunks_for(w as i64), chunks_for(h as i64), chunks_for(l as i64));
        let count = dims
            .0
            .checked_mul(dims.1)
            .and_then(|n| n.checked_mul(dims.2))
            .ok_or_else(|| "Region volume exceeds addressable memory".to_string())?;
        let mut chunks = Vec::new();
        chunks
            .try_reserve_exact(count)
            .map_err(|_| format!("Cannot allocate region with {count} chunks: out of memory"))?;
        chunks.resize(count, Chunk::uniform(background));
        Ok(Chunked {
            origin: bounds.min,
            bounds,
            background,
            dims,
            chunks,
        })
    }

    /// Storage adopting `cells`, laid out over `bounds` x fastest, then z,
    /// then y. `cells.len()` must be the volume of `bounds`.
    /// Collapses full interior uniform chunks (including non-air) to
    /// `Chunk::Uniform` so solid volumes do not allocate 16 KiB per chunk.
    pub(super) fn from_dense(bounds: BoundingBox, cells: Vec<u32>, background: u32) -> Self {
        let mut storage = Self::new(bounds.clone(), background)
            .expect("the dense cells already occupy the volume");
        let (w, h, l) = bounds.get_dimensions();
        let (w, h, l) = (w as usize, h as usize, l as usize);
        let (nx, ny, nz) = storage.dims;
        let mut slab_state = vec![0u8; nx * nz];

        for cy in 0..ny {
            slab_state.fill(0);
            let y0 = cy * SIDE;
            let y1 = (y0 + SIDE).min(h);
            let full_y = y1 - y0 == SIDE;
            for ry in 0..(y1 - y0) {
                let y = y0 + ry;
                for z in 0..l {
                    let row = &cells[(y * l + z) * w..(y * l + z + 1) * w];
                    let cz = z >> SHIFT;
                    let rz = z & MASK;
                    let full_z = (cz + 1) * SIDE <= l;
                    let row_idx = (ry << 4) | rz;
                    for cx in 0..nx {
                        let x0 = cx * SIDE;
                        let x1 = (x0 + SIDE).min(w);
                        let seg = &row[x0..x1];
                        let full_chunk = full_y && full_z && (x1 - x0 == SIDE);
                        let slot = cz * nx + cx;
                        let chunk_idx = (cy * nz + cz) * nx + cx;
                        match slab_state[slot] {
                            0 => {
                                let first = seg[0];
                                if seg.iter().all(|&v| v == first)
                                    && (first == background || full_chunk)
                                {
                                    storage.chunks[chunk_idx] = Chunk::uniform(first);
                                    slab_state[slot] = 1;
                                } else {
                                    storage.chunks[chunk_idx]
                                        .try_write_row_seg(row_idx, 0, seg)
                                        .expect("out of memory building chunked storage");
                                    slab_state[slot] = 2;
                                }
                            }
                            1 => {
                                let u = storage.chunks[chunk_idx].uniform_value().unwrap();
                                if !seg.iter().all(|&v| v == u) {
                                    storage.chunks[chunk_idx]
                                        .try_write_row_seg(row_idx, 0, seg)
                                        .expect("out of memory building chunked storage");
                                    slab_state[slot] = 2;
                                }
                            }
                            _ => {
                                storage.chunks[chunk_idx]
                                    .try_write_row_seg(row_idx, 0, seg)
                                    .expect("out of memory building chunked storage");
                            }
                        }
                    }
                }
            }
        }
        storage
    }

    /// Stream Sponge varint-encoded block indices (x fastest, then z, then y)
    /// straight into 16³ chunks without allocating a volume-sized `Vec<u32>`.
    /// Full interior uniform chunks stay `Chunk::Uniform`, and all chunk
    /// allocations are fallible.
    pub(super) fn from_sponge_varints(
        bounds: BoundingBox,
        mut raw: &[i8],
        palette_len: usize,
        background: u32,
    ) -> Result<Self, String> {
        #[inline]
        fn read_varint(slice: &mut &[i8]) -> Option<u32> {
            let mut out = 0u32;
            let mut shift = 0;
            while !slice.is_empty() {
                let byte = slice[0] as u8;
                *slice = &slice[1..];
                if shift == 28 && byte > 0x0f {
                    return None;
                }
                out |= ((byte & 0x7F) as u32) << shift;
                if byte & 0x80 == 0 {
                    return Some(out);
                }
                shift += 7;
            }
            None
        }

        let (w, h, l) = bounds.get_dimensions();
        let (w, h, l) = (w as usize, h as usize, l as usize);
        let expected_length = w
            .checked_mul(h)
            .and_then(|v| v.checked_mul(l))
            .ok_or_else(|| "Block data volume overflow".to_string())?;
        if raw.len() < expected_length {
            return Err("Block data length mismatch: truncated indices".to_string());
        }

        let mut storage = Self::new(bounds, background)?;
        let (nx, ny, nz) = storage.dims;
        let mut row_buf = vec![0u32; w];
        let mut slab_state = vec![0u8; nx * nz];

        for cy in 0..ny {
            slab_state.fill(0);
            let y0 = cy * SIDE;
            let y1 = (y0 + SIDE).min(h);
            let full_y = y1 - y0 == SIDE;
            for ry in 0..(y1 - y0) {
                for z in 0..l {
                    // Decode one X row of varints into `row_buf`.
                    let mut col = 0usize;
                    while col < w {
                        let remaining = w - col;
                        let limit = remaining.min(raw.len());
                        // In two's complement, `b < 0` iff `(b as u8) >= 0x80`.
                        let run = raw[..limit]
                            .iter()
                            .position(|&b| b < 0)
                            .unwrap_or(limit);
                        if run > 0 {
                            let dst = &mut row_buf[col..col + run];
                            for (d, &b) in dst.iter_mut().zip(&raw[..run]) {
                                let id = b as u8 as u32;
                                if (id as usize) >= palette_len {
                                    return Err(
                                        "Block data references a missing palette entry".to_string(),
                                    );
                                }
                                *d = id;
                            }
                            raw = &raw[run..];
                            col += run;
                            if col == w {
                                break;
                            }
                        }
                        let id = read_varint(&mut raw)
                            .ok_or_else(|| "Block data contains a truncated or invalid varint".to_string())?;
                        if (id as usize) >= palette_len {
                            return Err(
                                "Block data references a missing palette entry".to_string(),
                            );
                        }
                        row_buf[col] = id;
                        col += 1;
                    }

                    let cz = z >> SHIFT;
                    let rz = z & MASK;
                    let full_z = (cz + 1) * SIDE <= l;
                    let row_idx = (ry << 4) | rz;
                    for cx in 0..nx {
                        let x0 = cx * SIDE;
                        let x1 = (x0 + SIDE).min(w);
                        let seg = &row_buf[x0..x1];
                        let full_chunk = full_y && full_z && (x1 - x0 == SIDE);
                        let slot = cz * nx + cx;
                        let chunk_idx = (cy * nz + cz) * nx + cx;
                        match slab_state[slot] {
                            0 => {
                                let first = seg[0];
                                if seg.iter().all(|&v| v == first)
                                    && (first == background || full_chunk)
                                {
                                    storage.chunks[chunk_idx] = Chunk::uniform(first);
                                    slab_state[slot] = 1;
                                } else {
                                    storage.chunks[chunk_idx].try_write_row_seg(row_idx, 0, seg)?;
                                    slab_state[slot] = 2;
                                }
                            }
                            1 => {
                                let u = storage.chunks[chunk_idx].uniform_value().unwrap();
                                if !seg.iter().all(|&v| v == u) {
                                    storage.chunks[chunk_idx].try_write_row_seg(row_idx, 0, seg)?;
                                    slab_state[slot] = 2;
                                }
                            }
                            _ => {
                                storage.chunks[chunk_idx].try_write_row_seg(row_idx, 0, seg)?;
                            }
                        }
                    }
                }
            }
        }

        if !raw.is_empty() {
            return Err("Block data length mismatch: excess indices".to_string());
        }
        Ok(storage)
    }

    /// Stream Sponge varint-encoded block indices straight from any `BufRead`
    /// (e.g. `BufReader<GzDecoder>`) into 16³ chunks without ever allocating a
    /// volume-sized `Vec<i8>` or `Vec<u32>`.
    pub(super) fn from_sponge_varint_reader<R: std::io::BufRead>(
        bounds: BoundingBox,
        reader: &mut R,
        byte_len: usize,
        palette_len: usize,
        background: u32,
    ) -> Result<Self, String> {
        let (w, h, l) = bounds.get_dimensions();
        let (w, h, l) = (w as usize, h as usize, l as usize);
        let expected_length = w
            .checked_mul(h)
            .and_then(|v| v.checked_mul(l))
            .ok_or_else(|| "Block data volume overflow".to_string())?;
        if byte_len < expected_length {
            return Err("Block data length mismatch: truncated indices".to_string());
        }

        let mut storage = Self::new(bounds, background)?;
        let (nx, ny, nz) = storage.dims;
        let mut row_buf = vec![0u32; w];
        let mut slab_state = vec![0u8; nx * nz];
        let mut bytes_left = byte_len;

        let read_byte = |reader: &mut R, bytes_left: &mut usize| -> Result<u8, String> {
            if *bytes_left == 0 {
                return Err("Block data contains a truncated or invalid varint".to_string());
            }
            let buf = reader
                .fill_buf()
                .map_err(|e| format!("Failed to read schematic block data: {e}"))?;
            if buf.is_empty() {
                return Err("Block data length mismatch: truncated indices".to_string());
            }
            let b = buf[0];
            reader.consume(1);
            *bytes_left -= 1;
            Ok(b)
        };

        for cy in 0..ny {
            slab_state.fill(0);
            let y0 = cy * SIDE;
            let y1 = (y0 + SIDE).min(h);
            let full_y = y1 - y0 == SIDE;
            for ry in 0..(y1 - y0) {
                for z in 0..l {
                    let mut col = 0usize;
                    while col < w {
                        if bytes_left == 0 {
                            return Err("Block data length mismatch: truncated indices".to_string());
                        }
                        let buf = reader
                            .fill_buf()
                            .map_err(|e| format!("Failed to read schematic block data: {e}"))?;
                        if buf.is_empty() {
                            return Err("Block data length mismatch: truncated indices".to_string());
                        }
                        let avail = buf.len().min(bytes_left).min(w - col);
                        let run = buf[..avail]
                            .iter()
                            .position(|&b| b >= 0x80)
                            .unwrap_or(avail);
                        if run > 0 {
                            let dst = &mut row_buf[col..col + run];
                            for (d, &b) in dst.iter_mut().zip(&buf[..run]) {
                                let id = b as u32;
                                if (id as usize) >= palette_len {
                                    return Err(
                                        "Block data references a missing palette entry".to_string(),
                                    );
                                }
                                *d = id;
                            }
                            reader.consume(run);
                            bytes_left -= run;
                            col += run;
                            continue;
                        }
                        // Multi-byte varint starting at buf[0]
                        let mut out = 0u32;
                        let mut shift = 0;
                        let id = loop {
                            let byte = read_byte(reader, &mut bytes_left)?;
                            if shift == 28 && byte > 0x0f {
                                return Err(
                                    "Block data contains a truncated or invalid varint".to_string(),
                                );
                            }
                            out |= ((byte & 0x7F) as u32) << shift;
                            if byte & 0x80 == 0 {
                                break out;
                            }
                            shift += 7;
                        };
                        if (id as usize) >= palette_len {
                            return Err("Block data references a missing palette entry".to_string());
                        }
                        row_buf[col] = id;
                        col += 1;
                    }

                    let cz = z >> SHIFT;
                    let rz = z & MASK;
                    let full_z = (cz + 1) * SIDE <= l;
                    let row_idx = (ry << 4) | rz;
                    for cx in 0..nx {
                        let x0 = cx * SIDE;
                        let x1 = (x0 + SIDE).min(w);
                        let seg = &row_buf[x0..x1];
                        let full_chunk = full_y && full_z && (x1 - x0 == SIDE);
                        let slot = cz * nx + cx;
                        let chunk_idx = (cy * nz + cz) * nx + cx;
                        match slab_state[slot] {
                            0 => {
                                let first = seg[0];
                                if seg.iter().all(|&v| v == first)
                                    && (first == background || full_chunk)
                                {
                                    storage.chunks[chunk_idx] = Chunk::uniform(first);
                                    slab_state[slot] = 1;
                                } else {
                                    storage.chunks[chunk_idx].try_write_row_seg(row_idx, 0, seg)?;
                                    slab_state[slot] = 2;
                                }
                            }
                            1 => {
                                let u = storage.chunks[chunk_idx].uniform_value().unwrap();
                                if !seg.iter().all(|&v| v == u) {
                                    storage.chunks[chunk_idx].try_write_row_seg(row_idx, 0, seg)?;
                                    slab_state[slot] = 2;
                                }
                            }
                            _ => {
                                storage.chunks[chunk_idx].try_write_row_seg(row_idx, 0, seg)?;
                            }
                        }
                    }
                }
            }
        }

        if bytes_left != 0 {
            return Err("Block data length mismatch: excess indices".to_string());
        }
        Ok(storage)
    }

    #[allow(dead_code)]
    #[inline]
    pub(super) fn chunk_ref(&self, cx: usize, cy: usize, cz: usize) -> ChunkRef {
        let (nx, _, nz) = self.dims;
        self.chunks[(cy * nz + cz) * nx + cx].as_ref()
    }

    pub(super) fn bounds(&self) -> &BoundingBox {
        &self.bounds
    }

    pub(super) fn origin(&self) -> (i32, i32, i32) {
        self.origin
    }

    pub(super) fn dims(&self) -> (usize, usize, usize) {
        self.dims
    }

    /// Directly replace an aligned 16³ chunk on a fresh storage (zero copy).
    #[inline]
    pub(super) fn set_aligned_chunk_cells(
        &mut self,
        cx: usize,
        cy: usize,
        cz: usize,
        cells: Box<[u32; CELLS]>,
    ) {
        let (nx, _, nz) = self.dims;
        let idx = (cy * nz + cz) * nx + cx;
        self.chunks[idx] = Chunk::from_cells_array(cells);
    }

    /// Directly set an aligned 16³ chunk to a uniform value (zero allocation).
    #[inline]
    pub(super) fn set_aligned_chunk_uniform(
        &mut self,
        cx: usize,
        cy: usize,
        cz: usize,
        value: u32,
    ) {
        let (nx, _, nz) = self.dims;
        let idx = (cy * nz + cz) * nx + cx;
        self.chunks[idx] = Chunk::uniform(value);
    }

    /// Bulk-fill `[min..=max]` with `value`, keeping completely-covered 16³ chunks
    /// as `Chunk::Uniform(value)` whenever `allowed` is `None`.
    /// Returns `(non_air_delta, cleared_any_non_air, written_bounds)`.
    pub(super) fn fill_box_uniform(
        &mut self,
        min: (i32, i32, i32),
        max: (i32, i32, i32),
        value: u32,
        air: u32,
        assume_all_air: bool,
        allowed: Option<&[bool]>,
    ) -> (i64, bool, Option<BoundingBox>) {
        let (lx0, ly0, lz0) = self.local(min.0, min.1, min.2);
        let (lx1, ly1, lz1) = self.local(max.0, max.1, max.2);
        let (cx0, cy0, cz0) = (lx0 >> SHIFT, ly0 >> SHIFT, lz0 >> SHIFT);
        let (cx1, cy1, cz1) = (lx1 >> SHIFT, ly1 >> SHIFT, lz1 >> SHIFT);
        let (nx, _, nz) = self.dims;
        let new_is_air = value == air;
        let mut air_delta: i64 = 0;
        let mut cleared = false;
        let mut wrote_min = (i32::MAX, i32::MAX, i32::MAX);
        let mut wrote_max = (i32::MIN, i32::MIN, i32::MIN);
        let mut any_non_air_written = false;

        for cy in cy0..=cy1 {
            let chunk_y0 = self.origin.1 + (cy * SIDE) as i32;
            let ry0 = if cy == cy0 { ly0 & MASK } else { 0 };
            let ry1 = if cy == cy1 { ly1 & MASK } else { SIDE - 1 };
            let full_y = ry0 == 0 && ry1 == SIDE - 1;
            for cz in cz0..=cz1 {
                let chunk_z0 = self.origin.2 + (cz * SIDE) as i32;
                let rz0 = if cz == cz0 { lz0 & MASK } else { 0 };
                let rz1 = if cz == cz1 { lz1 & MASK } else { SIDE - 1 };
                let full_z = rz0 == 0 && rz1 == SIDE - 1;
                let row_chunk_base = (cy * nz + cz) * nx;
                for cx in cx0..=cx1 {
                    let chunk_x0 = self.origin.0 + (cx * SIDE) as i32;
                    let rx0 = if cx == cx0 { lx0 & MASK } else { 0 };
                    let rx1 = if cx == cx1 { lx1 & MASK } else { SIDE - 1 };
                    let full_chunk = full_y && full_z && rx0 == 0 && rx1 == SIDE - 1;
                    let chunk = &mut self.chunks[row_chunk_base + cx];

                    if let Some(allow_map) = allowed {
                        // Masked write: check if chunk is uniform first.
                        if let Some(old_v) = chunk.uniform_value() {
                            if !allow_map.get(old_v as usize).copied().unwrap_or(false) {
                                continue;
                            }
                            if old_v == value {
                                if !new_is_air {
                                    any_non_air_written = true;
                                    wrote_min.0 = wrote_min.0.min(chunk_x0 + rx0 as i32);
                                    wrote_min.1 = wrote_min.1.min(chunk_y0 + ry0 as i32);
                                    wrote_min.2 = wrote_min.2.min(chunk_z0 + rz0 as i32);
                                    wrote_max.0 = wrote_max.0.max(chunk_x0 + rx1 as i32);
                                    wrote_max.1 = wrote_max.1.max(chunk_y0 + ry1 as i32);
                                    wrote_max.2 = wrote_max.2.max(chunk_z0 + rz1 as i32);
                                }
                                continue;
                            }
                            if full_chunk {
                                let cells = CELLS as i64;
                                if old_v == air && !new_is_air {
                                    air_delta += cells;
                                } else if old_v != air && new_is_air {
                                    air_delta -= cells;
                                    cleared = true;
                                }
                                *chunk = Chunk::uniform(value);
                                if !new_is_air {
                                    any_non_air_written = true;
                                    wrote_min.0 = wrote_min.0.min(chunk_x0);
                                    wrote_min.1 = wrote_min.1.min(chunk_y0);
                                    wrote_min.2 = wrote_min.2.min(chunk_z0);
                                    wrote_max.0 = wrote_max.0.max(chunk_x0 + 15);
                                    wrote_max.1 = wrote_max.1.max(chunk_y0 + 15);
                                    wrote_max.2 = wrote_max.2.max(chunk_z0 + 15);
                                }
                                continue;
                            }
                        }
                        let cells = chunk.cells_mut();
                        for ry in ry0..=ry1 {
                            let wy = chunk_y0 + ry as i32;
                            for rz in rz0..=rz1 {
                                let wz = chunk_z0 + rz as i32;
                                let start = (ry << 8) | (rz << 4);
                                for rx in rx0..=rx1 {
                                    let old_v = cells[start + rx];
                                    if allow_map.get(old_v as usize).copied().unwrap_or(false) {
                                        cells[start + rx] = value;
                                        if old_v == air && !new_is_air {
                                            air_delta += 1;
                                        } else if old_v != air && new_is_air {
                                            air_delta -= 1;
                                            cleared = true;
                                        }
                                        if !new_is_air {
                                            let wx = chunk_x0 + rx as i32;
                                            any_non_air_written = true;
                                            wrote_min.0 = wrote_min.0.min(wx);
                                            wrote_min.1 = wrote_min.1.min(wy);
                                            wrote_min.2 = wrote_min.2.min(wz);
                                            wrote_max.0 = wrote_max.0.max(wx);
                                            wrote_max.1 = wrote_max.1.max(wy);
                                            wrote_max.2 = wrote_max.2.max(wz);
                                        }
                                    }
                                }
                            }
                        }
                        continue;
                    }

                    // Unmasked replace fill!
                    if full_chunk {
                        if assume_all_air {
                            if !new_is_air {
                                air_delta += CELLS as i64;
                                *chunk = Chunk::uniform(value);
                                any_non_air_written = true;
                                wrote_min.0 = wrote_min.0.min(chunk_x0);
                                wrote_min.1 = wrote_min.1.min(chunk_y0);
                                wrote_min.2 = wrote_min.2.min(chunk_z0);
                                wrote_max.0 = wrote_max.0.max(chunk_x0 + 15);
                                wrote_max.1 = wrote_max.1.max(chunk_y0 + 15);
                                wrote_max.2 = wrote_max.2.max(chunk_z0 + 15);
                            }
                            continue;
                        }
                        if let Some(old_v) = chunk.uniform_value() {
                            if old_v != value {
                                if old_v == air && !new_is_air {
                                    air_delta += CELLS as i64;
                                } else if old_v != air && new_is_air {
                                    air_delta -= CELLS as i64;
                                    cleared = true;
                                }
                                *chunk = Chunk::uniform(value);
                            }
                        } else {
                            let was_air = chunk.count_matching(air);
                            if new_is_air {
                                let was_non_air = CELLS as i64 - was_air;
                                air_delta -= was_non_air;
                                if was_non_air > 0 {
                                    cleared = true;
                                }
                            } else {
                                air_delta += was_air;
                            }
                            *chunk = Chunk::uniform(value);
                        }
                        if !new_is_air {
                            any_non_air_written = true;
                            wrote_min.0 = wrote_min.0.min(chunk_x0);
                            wrote_min.1 = wrote_min.1.min(chunk_y0);
                            wrote_min.2 = wrote_min.2.min(chunk_z0);
                            wrote_max.0 = wrote_max.0.max(chunk_x0 + 15);
                            wrote_max.1 = wrote_max.1.max(chunk_y0 + 15);
                            wrote_max.2 = wrote_max.2.max(chunk_z0 + 15);
                        }
                        continue;
                    }

                    // Partial chunk unmasked replace fill.
                    if chunk.uniform_value() == Some(value) {
                        if !new_is_air {
                            any_non_air_written = true;
                            wrote_min.0 = wrote_min.0.min(chunk_x0 + rx0 as i32);
                            wrote_min.1 = wrote_min.1.min(chunk_y0 + ry0 as i32);
                            wrote_min.2 = wrote_min.2.min(chunk_z0 + rz0 as i32);
                            wrote_max.0 = wrote_max.0.max(chunk_x0 + rx1 as i32);
                            wrote_max.1 = wrote_max.1.max(chunk_y0 + ry1 as i32);
                            wrote_max.2 = wrote_max.2.max(chunk_z0 + rz1 as i32);
                        }
                        continue;
                    }
                    let row_len = rx1 - rx0 + 1;
                    let cells = chunk.cells_mut();
                    for ry in ry0..=ry1 {
                        for rz in rz0..=rz1 {
                            let start = (ry << 8) | (rz << 4) | rx0;
                            let slice = &mut cells[start..start + row_len];
                            if assume_all_air {
                                if !new_is_air {
                                    air_delta += row_len as i64;
                                    slice.fill(value);
                                }
                            } else {
                                let was_air = slice.iter().filter(|&&c| c == air).count() as i64;
                                if new_is_air {
                                    let was_non_air = row_len as i64 - was_air;
                                    air_delta -= was_non_air;
                                    if was_non_air > 0 {
                                        cleared = true;
                                    }
                                } else {
                                    air_delta += was_air;
                                }
                                slice.fill(value);
                            }
                        }
                    }
                    if !new_is_air {
                        any_non_air_written = true;
                        wrote_min.0 = wrote_min.0.min(chunk_x0 + rx0 as i32);
                        wrote_min.1 = wrote_min.1.min(chunk_y0 + ry0 as i32);
                        wrote_min.2 = wrote_min.2.min(chunk_z0 + rz0 as i32);
                        wrote_max.0 = wrote_max.0.max(chunk_x0 + rx1 as i32);
                        wrote_max.1 = wrote_max.1.max(chunk_y0 + ry1 as i32);
                        wrote_max.2 = wrote_max.2.max(chunk_z0 + rz1 as i32);
                    }
                }
            }
        }
        let written_box = any_non_air_written.then(|| BoundingBox::new(wrote_min, wrote_max));
        (air_delta, cleared, written_box)
    }

    /// Write a contiguous X row of `src` values starting at `(x0, y, z)`,
    /// skipping cells equal to `sentinel` and honoring `allowed`.
    /// Returns `(non_air_delta, cleared_any_non_air, Option<(min_x, max_x)>)` of non-air writes.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn write_row_masked(
        &mut self,
        y: i32,
        z: i32,
        x0: i32,
        src: &[u32],
        sentinel: u32,
        air: u32,
        assume_all_air: bool,
        allowed: Option<&[bool]>,
    ) -> (i64, bool, Option<(i32, i32)>) {
        let (mut chunk_idx, row, mut offset) = self.row_start(x0, y, z);
        let mut done = 0usize;
        let mut air_delta: i64 = 0;
        let mut cleared = false;
        let mut min_x = i32::MAX;
        let mut max_x = i32::MIN;

        while done < src.len() {
            let len = (SIDE - offset).min(src.len() - done);
            let part = &src[done..done + len];
            let chunk = &mut self.chunks[chunk_idx];

            // Fast skip if nothing in `part` needs writing to this chunk.
            let any_to_write = if let Some(u) = chunk.uniform_value() {
                part.iter().any(|&v| v != sentinel && v != u)
            } else {
                part.iter().any(|&v| v != sentinel)
            };

            if any_to_write {
                let start = row * SIDE + offset;
                let dst = &mut chunk.cells_mut()[start..start + len];
                let seg_x0 = x0 + done as i32;
                if let Some(allow_map) = allowed {
                    for i in 0..len {
                        let v = part[i];
                        if v == sentinel {
                            continue;
                        }
                        let old = dst[i];
                        if allow_map.get(old as usize).copied().unwrap_or(false) {
                            dst[i] = v;
                            if old == air && v != air {
                                air_delta += 1;
                            } else if old != air && v == air {
                                air_delta -= 1;
                                cleared = true;
                            }
                            if v != air {
                                let wx = seg_x0 + i as i32;
                                min_x = min_x.min(wx);
                                max_x = max_x.max(wx);
                            }
                        }
                    }
                } else if assume_all_air {
                    for i in 0..len {
                        let v = part[i];
                        if v != sentinel {
                            dst[i] = v;
                            if v != air {
                                air_delta += 1;
                                let wx = seg_x0 + i as i32;
                                min_x = min_x.min(wx);
                                max_x = max_x.max(wx);
                            }
                        }
                    }
                } else {
                    for i in 0..len {
                        let v = part[i];
                        if v == sentinel {
                            continue;
                        }
                        let old = dst[i];
                        dst[i] = v;
                        if old == air && v != air {
                            air_delta += 1;
                        } else if old != air && v == air {
                            air_delta -= 1;
                            cleared = true;
                        }
                        if v != air {
                            let wx = seg_x0 + i as i32;
                            min_x = min_x.min(wx);
                            max_x = max_x.max(wx);
                        }
                    }
                }
            } else if let Some(u) = chunk.uniform_value() {
                if u != air {
                    // Track tight_bounds if we "wrote" the same non-air value over an allowed cell
                    let seg_x0 = x0 + done as i32;
                    let allow_u = allowed.is_none_or(|m| m.get(u as usize).copied().unwrap_or(false));
                    if allow_u {
                        for (i, &v) in part.iter().enumerate() {
                            if v != sentinel && v != air {
                                let wx = seg_x0 + i as i32;
                                min_x = min_x.min(wx);
                                max_x = max_x.max(wx);
                            }
                        }
                    }
                }
            }

            done += len;
            chunk_idx += 1;
            offset = 0;
        }
        let span = (min_x <= max_x).then_some((min_x, max_x));
        (air_delta, cleared, span)
    }

    #[inline(always)]
    fn local(&self, x: i32, y: i32, z: i32) -> (usize, usize, usize) {
        // i64: a box may span more than i32::MAX cells along an axis.
        (
            (x as i64 - self.origin.0 as i64) as usize,
            (y as i64 - self.origin.1 as i64) as usize,
            (z as i64 - self.origin.2 as i64) as usize,
        )
    }

    /// The value at a cell inside the bounds.
    #[inline(always)]
    pub(super) fn get(&self, x: i32, y: i32, z: i32) -> u32 {
        let (chunk, cell) = locate(self.local(x, y, z), self.dims);
        self.chunks[chunk].get(cell)
    }

    /// Write a cell inside the bounds, returning its previous value.
    #[inline(always)]
    pub(super) fn set(&mut self, x: i32, y: i32, z: i32, value: u32) -> u32 {
        let (chunk, cell) = locate(self.local(x, y, z), self.dims);
        self.chunks[chunk].set_cell(cell, value)
    }

    /// `(chunk index, cell row within the chunk, first x offset in the chunk)`
    /// for the start of row `(y, z)` at `x`.
    #[inline(always)]
    fn row_start(&self, x: i32, y: i32, z: i32) -> (usize, usize, usize) {
        let (lx, ly, lz) = self.local(x, y, z);
        let (chunk, _) = locate((lx, ly, lz), self.dims);
        (chunk, ((ly & MASK) << 4) | (lz & MASK), lx & MASK)
    }

    /// The cells `x0..=x1` of row `(y, z)` as `(first x, slice)` segments, in
    /// x order. The row must lie inside the bounds.
    #[inline]
    pub(super) fn row(&self, y: i32, z: i32, x0: i32, x1: i32) -> ChunkRow<'_> {
        let (chunk, row, offset) = self.row_start(x0, y, z);
        ChunkRow { chunks: &self.chunks, chunk, row, offset, x: x0, x1 }
    }

    /// Mutable counterpart of [`Self::row`], visiting each segment.
    pub(super) fn row_mut(&mut self, y: i32, z: i32, x0: i32, x1: i32, mut f: impl FnMut(i32, &mut [u32])) {
        let (mut chunk, row, mut offset) = self.row_start(x0, y, z);
        let mut x = x0;
        while x <= x1 {
            let len = (SIDE - offset).min((x1 - x) as usize + 1);
            let start = row * SIDE + offset;
            f(x, &mut self.chunks[chunk].cells_mut()[start..start + len]);
            x += len as i32;
            chunk += 1;
            offset = 0;
        }
    }

    /// Write `values` into row `(y, z)` from `x0`, leaving uniform chunks
    /// that already hold the values untouched.
    pub(super) fn write_row(&mut self, y: i32, z: i32, x0: i32, values: &[u32]) {
        let (mut chunk, row, mut offset) = self.row_start(x0, y, z);
        let mut done = 0;
        while done < values.len() {
            let len = (SIDE - offset).min(values.len() - done);
            let part = &values[done..done + len];
            let target = &mut self.chunks[chunk];
            if target.uniform_value().is_none_or(|v| part.iter().any(|&p| p != v)) {
                target
                    .try_write_row_seg(row, offset, part)
                    .expect("out of memory writing row");
            }
            done += len;
            chunk += 1;
            offset = 0;
        }
    }

    fn read_row(&self, y: i32, z: i32, x0: i32, x1: i32, out: &mut Vec<u32>) {
        out.clear();
        for (_, cells) in self.row(y, z, x0, x1) {
            out.extend_from_slice(&cells);
        }
    }

    /// Reverse the cells `x0..=x1` of row `(y, z)`.
    pub(super) fn reverse_row(&mut self, y: i32, z: i32, x0: i32, x1: i32) {
        let mut cells = Vec::with_capacity((x1 - x0 + 1) as usize);
        self.read_row(y, z, x0, x1, &mut cells);
        if cells.iter().all(|&cell| cell == cells[0]) {
            return;
        }
        cells.reverse();
        self.write_row(y, z, x0, &cells);
    }

    /// Swap the full-width rows `(ya, za)` and `(yb, zb)`.
    pub(super) fn swap_rows(&mut self, (ya, za): (i32, i32), (yb, zb): (i32, i32)) {
        if (ya, za) == (yb, zb) {
            return;
        }
        let (x0, x1) = (self.bounds.min.0, self.bounds.max.0);
        let (mut a, mut b) = (Vec::new(), Vec::new());
        self.read_row(ya, za, x0, x1, &mut a);
        self.read_row(yb, zb, x0, x1, &mut b);
        if a != b {
            self.write_row(ya, za, x0, &b);
            self.write_row(yb, zb, x0, &a);
        }
    }

    /// Swap the full layers `ya` and `yb`.
    pub(super) fn swap_layers(&mut self, ya: i32, yb: i32) {
        for z in self.bounds.min.2..=self.bounds.max.2 {
            self.swap_rows((ya, z), (yb, z));
        }
    }

    /// Flip all cells inside `bbox` along the X axis in place.
    pub(super) fn flip_x(&mut self, bbox: &BoundingBox) {
        let (min, max) = (bbox.min, bbox.max);
        for y in min.1..=max.1 {
            for z in min.2..=max.2 {
                self.reverse_row(y, z, min.0, max.0);
            }
        }
    }

    /// Flip all cells inside `bbox` along the Y axis in place.
    pub(super) fn flip_y(&mut self, bbox: &BoundingBox) {
        let (min_y, max_y) = (bbox.min.1, bbox.max.1);
        for k in 0..(max_y - min_y + 1) / 2 {
            self.swap_layers(min_y + k, max_y - k);
        }
    }

    /// Flip all cells inside `bbox` along the Z axis in place.
    pub(super) fn flip_z(&mut self, bbox: &BoundingBox) {
        let (min, max) = (bbox.min, bbox.max);
        for y in min.1..=max.1 {
            for k in 0..(max.2 - min.2 + 1) / 2 {
                self.swap_rows((y, min.2 + k), (y, max.2 - k));
            }
        }
    }

    /// Set every cell to `value`.
    pub(super) fn fill(&mut self, value: u32) {
        self.chunks.fill(Chunk::uniform(value));
    }

    /// Apply `f` to every stored value, and to the background.
    pub(super) fn map_values(&mut self, mut f: impl FnMut(u32) -> u32) {
        self.background = f(self.background);
        for chunk in &mut self.chunks {
            match chunk {
                Chunk::Uniform(v) => *v = f(*v),
                Chunk::Nibbles(_) | Chunk::Bytes(_) => {
                    let mut tmp = Box::new([0u32; CELLS]);
                    match chunk {
                        Chunk::Nibbles(nibs) => {
                            for (i, &b) in nibs.iter().enumerate() {
                                tmp[i * 2] = f((b & 0x0f) as u32);
                                tmp[i * 2 + 1] = f((b >> 4) as u32);
                            }
                        }
                        Chunk::Bytes(bytes) => {
                            for (dst, &b) in tmp.iter_mut().zip(bytes.iter()) {
                                *dst = f(b as u32);
                            }
                        }
                        _ => unreachable!(),
                    }
                    *chunk = Chunk::from_cells_array(tmp);
                }
                Chunk::Cells(cells) => Arc::make_mut(cells).iter_mut().for_each(|cell| *cell = f(*cell)),
            }
        }
    }

    /// The cells of `area` (inside the bounds), x fastest, then z, then y.
    pub(super) fn dense(&self, area: &BoundingBox) -> Cow<'_, [u32]> {
        let mut out = Vec::with_capacity(area.volume() as usize);
        for y in area.min.1..=area.max.1 {
            for z in area.min.2..=area.max.2 {
                for (_, cells) in self.row(y, z, area.min.0, area.max.0) {
                    out.extend_from_slice(&cells);
                }
            }
        }
        Cow::Owned(out)
    }

    /// Grow to `new_bounds`, which must contain the current bounds; new
    /// cells hold the background. Only the chunk grid is rebuilt: the grid
    /// extends by whole chunks, so existing chunks move as a whole.
    pub(super) fn grow(&mut self, new_bounds: BoundingBox) {
        if new_bounds == self.bounds {
            return;
        }
        debug_assert!(new_bounds.contains(self.bounds.min) && new_bounds.contains(self.bounds.max));
        // Whole chunks to prepend per axis so the grid reaches the new min.
        let ahead = |origin: i32, min: i32| chunks_for(origin as i64 - min as i64);
        let shift = (
            ahead(self.origin.0, new_bounds.min.0),
            ahead(self.origin.1, new_bounds.min.1),
            ahead(self.origin.2, new_bounds.min.2),
        );
        let origin = (
            (self.origin.0 as i64 - (shift.0 * SIDE) as i64) as i32,
            (self.origin.1 as i64 - (shift.1 * SIDE) as i64) as i32,
            (self.origin.2 as i64 - (shift.2 * SIDE) as i64) as i32,
        );
        let span = |max: i32, origin: i32| chunks_for(max as i64 - origin as i64 + 1);
        let dims = (
            span(new_bounds.max.0, origin.0),
            span(new_bounds.max.1, origin.1),
            span(new_bounds.max.2, origin.2),
        );
        if dims != self.dims || shift != (0, 0, 0) {
            let mut chunks = vec![Chunk::uniform(self.background); dims.0 * dims.1 * dims.2];
            let (nx, ny, nz) = self.dims;
            let mut old = std::mem::take(&mut self.chunks).into_iter();
            for cy in 0..ny {
                for cz in 0..nz {
                    for cx in 0..nx {
                        let at = ((cy + shift.1) * dims.2 + cz + shift.2) * dims.0 + cx + shift.0;
                        chunks[at] = old.next().expect("chunk per grid cell");
                    }
                }
            }
            self.chunks = chunks;
            self.dims = dims;
            self.origin = origin;
        }
        self.bounds = new_bounds;
    }

    /// Copy the cells of `area` (inside both boxes) from `src`.
    pub(super) fn copy_box_from(&mut self, src: &Chunked, area: &BoundingBox) {
        let mut row = Vec::with_capacity((area.max.0 - area.min.0 + 1) as usize);
        for y in area.min.1..=area.max.1 {
            for z in area.min.2..=area.max.2 {
                src.read_row(y, z, area.min.0, area.max.0, &mut row);
                self.write_row(y, z, area.min.0, &row);
            }
        }
    }

    /// Move the box by an offset; cells keep their values.
    pub(super) fn translate(&mut self, dx: i32, dy: i32, dz: i32) {
        let (min, max) = (self.bounds.min, self.bounds.max);
        self.bounds = BoundingBox::new(
            (min.0 + dx, min.1 + dy, min.2 + dz),
            (max.0 + dx, max.1 + dy, max.2 + dz),
        );
        self.origin = (self.origin.0 + dx, self.origin.1 + dy, self.origin.2 + dz);
    }

    /// Count of cells inside the bounds that are not `air`, and the box they
    /// span. Uniform chunks are counted without visiting their cells.
    pub(super) fn content(&self, air: u32) -> (usize, Option<BoundingBox>) {
        let mut count = 0usize;
        let mut span: Option<BoundingBox> = None;
        let mut extend = |b: BoundingBox| {
            span = Some(match span.take() {
                Some(s) => s.union(&b),
                None => b,
            });
        };
        let (nx, _, nz) = self.dims;
        for (index, chunk) in self.chunks.iter().enumerate() {
            if chunk.uniform_value() == Some(air) {
                continue;
            }
            let (cx, cz, cy) = (index % nx, (index / nx) % nz, index / (nx * nz));
            let lo = (
                self.origin.0 as i64 + (cx * SIDE) as i64,
                self.origin.1 as i64 + (cy * SIDE) as i64,
                self.origin.2 as i64 + (cz * SIDE) as i64,
            );
            let clip = |lo: i64, b_min: i32, b_max: i32| {
                (lo.max(b_min as i64) as i32, (lo + SIDE as i64 - 1).min(b_max as i64) as i32)
            };
            let (x0, x1) = clip(lo.0, self.bounds.min.0, self.bounds.max.0);
            let (y0, y1) = clip(lo.1, self.bounds.min.1, self.bounds.max.1);
            let (z0, z1) = clip(lo.2, self.bounds.min.2, self.bounds.max.2);
            if x0 > x1 || y0 > y1 || z0 > z1 {
                continue;
            }
            if chunk.uniform_value().is_some() {
                let cells = (x1 - x0 + 1) as usize * (y1 - y0 + 1) as usize * (z1 - z0 + 1) as usize;
                count += cells;
                extend(BoundingBox::new((x0, y0, z0), (x1, y1, z1)));
                continue;
            }
            let (ox, oy, oz) = (lo.0 as i32, lo.1 as i32, lo.2 as i32);
            let x_off = (x0 - ox) as usize;
            let x_len = (x1 - x0 + 1) as usize;
            for y in y0..=y1 {
                for z in z0..=z1 {
                    let row = chunk.row_seg((((y - oy) as usize) << 4) | (z - oz) as usize, x_off, x_len);
                    let row_count = row.iter().filter(|&&b| b != air).count();
                    if row_count == 0 {
                        continue;
                    }
                    count += row_count;
                    let first = row.iter().position(|&b| b != air).unwrap_or(0) as i32;
                    let last = row.iter().rposition(|&b| b != air).unwrap_or(0) as i32;
                    extend(BoundingBox::new((x0 + first, y, z), (x0 + last, y, z)));
                }
            }
        }
        (count, span)
    }

    /// Count cells per palette index inside `self.bounds` and compute the
    /// tight bounding box of non-air cells. Uniform chunks are counted in O(1).
    pub(super) fn palette_counts(
        &self,
        palette_len: usize,
        air: u32,
    ) -> (Vec<usize>, Option<BoundingBox>) {
        let mut counts = vec![0usize; palette_len];
        let mut span: Option<BoundingBox> = None;
        let mut extend = |b: BoundingBox| {
            span = Some(match span.take() {
                Some(s) => s.union(&b),
                None => b,
            });
        };
        let (nx, _, nz) = self.dims;
        for (index, chunk) in self.chunks.iter().enumerate() {
            let (cx, cz, cy) = (index % nx, (index / nx) % nz, index / (nx * nz));
            let lo = (
                self.origin.0 as i64 + (cx * SIDE) as i64,
                self.origin.1 as i64 + (cy * SIDE) as i64,
                self.origin.2 as i64 + (cz * SIDE) as i64,
            );
            let clip = |lo: i64, b_min: i32, b_max: i32| {
                (
                    lo.max(b_min as i64) as i32,
                    (lo + SIDE as i64 - 1).min(b_max as i64) as i32,
                )
            };
            let (x0, x1) = clip(lo.0, self.bounds.min.0, self.bounds.max.0);
            let (y0, y1) = clip(lo.1, self.bounds.min.1, self.bounds.max.1);
            let (z0, z1) = clip(lo.2, self.bounds.min.2, self.bounds.max.2);
            if x0 > x1 || y0 > y1 || z0 > z1 {
                continue;
            }
            if let Some(u) = chunk.uniform_value() {
                let cells =
                    (x1 - x0 + 1) as usize * (y1 - y0 + 1) as usize * (z1 - z0 + 1) as usize;
                if let Some(slot) = counts.get_mut(u as usize) {
                    *slot += cells;
                }
                if u != air {
                    extend(BoundingBox::new((x0, y0, z0), (x1, y1, z1)));
                }
                continue;
            }
            let (ox, oy, oz) = (lo.0 as i32, lo.1 as i32, lo.2 as i32);
            let x_off = (x0 - ox) as usize;
            let x_len = (x1 - x0 + 1) as usize;
            for y in y0..=y1 {
                for z in z0..=z1 {
                    let row = chunk.row_seg((((y - oy) as usize) << 4) | (z - oz) as usize, x_off, x_len);
                    let mut first: Option<i32> = None;
                    let mut last: i32 = 0;
                    for (dx, &b) in row.iter().enumerate() {
                        if let Some(slot) = counts.get_mut(b as usize) {
                            *slot += 1;
                        }
                        if b != air {
                            let wx = x0 + dx as i32;
                            if first.is_none() {
                                first = Some(wx);
                            }
                            last = wx;
                        }
                    }
                    if let Some(f) = first {
                        extend(BoundingBox::new((f, y, z), (last, y, z)));
                    }
                }
            }
        }
        (counts, span)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: index arithmetic must not wrap for a box far wider than
    /// i32 cells (the build-extractor mega-terrain repro, ~600M cells).
    #[test]
    fn locate_does_not_overflow_for_huge_boxes() {
        let dims = (82448 / 16 + 1, 384 / 16, 18944 / 16);
        let (chunk, cell) = locate((82447, 383, 18943), dims);
        assert_eq!(chunk, ((383 / 16) * dims.2 + 18943 / 16) * dims.0 + 82447 / 16);
        assert_eq!(cell, (15 << 8) | (15 << 4) | 15);
    }

    #[test]
    fn only_edited_chunks_detach_from_snapshots() {
        let mut a = Chunked::new(BoundingBox::new((0, 0, 0), (31, 15, 15)), 0).unwrap();
        a.set(0, 0, 0, 1);
        a.set(16, 0, 0, 2);
        let b = a.clone();
        let shared = |a: &Chunked, b: &Chunked, i: usize| {
            matches!((&a.chunks[i], &b.chunks[i]), (Chunk::Nibbles(x), Chunk::Nibbles(y)) if std::sync::Arc::ptr_eq(x,y))
        };
        assert!(shared(&a, &b, 0));
        a.set(1, 0, 0, 3);
        assert!(!shared(&a, &b, 0));
        assert!(shared(&a, &b, 1));
        assert_eq!(b.get(1, 0, 0), 0);
    }

    #[test]
    fn rows_cross_chunks_and_growth_keeps_cells() {
        let mut storage = Chunked::new(BoundingBox::new((-5, 0, 0), (40, 3, 2)), 0).unwrap();
        for x in -5..=40 {
            storage.set(x, 1, 2, (x + 10) as u32);
        }
        let row: Vec<u32> = storage.row(1, 2, -5, 40).flat_map(|(_, c)| c.to_vec()).collect();
        assert_eq!(row, (5..=50).collect::<Vec<u32>>());
        storage.grow(BoundingBox::new((-40, -20, -3), (70, 3, 2)));
        assert_eq!(storage.get(-5, 1, 2), 5);
        assert_eq!(storage.get(40, 1, 2), 50);
        assert_eq!(storage.get(-40, -20, -3), 0);
        storage.reverse_row(1, 2, -5, 40);
        assert_eq!(storage.get(-5, 1, 2), 50);
        assert_eq!(storage.content(0).0, 46);
    }

    #[test]
    fn narrow_chunks_pack_nibbles_and_bytes_and_upgrade_losslessly() {
        let bbox = BoundingBox::new((0, 0, 0), (31, 15, 15));
        let mut storage = Chunked::new(bbox.clone(), 0).unwrap();

        // Chunk (0,0,0): values in 0..=15 -> 4-bit Nibbles (2 KiB)
        for y in 0..16 {
            for z in 0..16 {
                for x in 0..16 {
                    storage.set(x, y, z, ((x + y + z) & 15) as u32);
                }
            }
        }
        assert!(matches!(storage.chunks[0], Chunk::Nibbles(_)));

        // Chunk (1,0,0): values in 0..=200 -> 8-bit Bytes (4 KiB)
        for y in 0..16 {
            for z in 0..16 {
                for x in 16..32 {
                    storage.set(x, y, z, ((x * 7 + y * 3 + z) % 201) as u32);
                }
            }
        }
        assert!(matches!(storage.chunks[1], Chunk::Bytes(_)));

        // Verify get() and row() across both chunks
        for y in 0..16 {
            for z in 0..16 {
                let mut row_vals = Vec::new();
                for (_, seg) in storage.row(y, z, 0, 31) {
                    row_vals.extend_from_slice(&seg);
                }
                assert_eq!(row_vals.len(), 32);
                for x in 0..16 {
                    let exp = ((x + y + z) & 15) as u32;
                    assert_eq!(storage.get(x, y, z), exp);
                    assert_eq!(row_vals[x as usize], exp);
                }
                for x in 16..32 {
                    let exp = ((x * 7 + y * 3 + z) % 201) as u32;
                    assert_eq!(storage.get(x, y, z), exp);
                    assert_eq!(row_vals[x as usize], exp);
                }
            }
        }

        // Upgrade Nibbles -> Bytes -> Cells losslessly
        assert_eq!(storage.set(3, 4, 5, 42), ((3 + 4 + 5) & 15) as u32);
        assert!(matches!(storage.chunks[0], Chunk::Bytes(_)));
        assert_eq!(storage.get(3, 4, 5), 42);
        assert_eq!(storage.get(2, 4, 5), ((2 + 4 + 5) & 15) as u32);

        assert_eq!(storage.set(3, 4, 5, 1000), 42);
        assert!(matches!(storage.chunks[0], Chunk::Cells(_)));
        assert_eq!(storage.get(3, 4, 5), 1000);
        assert_eq!(storage.get(4, 4, 5), ((4 + 4 + 5) & 15) as u32);

        // set_aligned_chunk_cells compacts to Nibbles / Bytes / Uniform
        let mut arr = Box::new([0u32; CELLS]);
        for (i, v) in arr.iter_mut().enumerate() {
            *v = (i & 7) as u32;
        }
        storage.set_aligned_chunk_cells(0, 0, 0, arr);
        assert!(matches!(storage.chunks[0], Chunk::Nibbles(_)));
        assert_eq!(storage.get(5, 0, 0), 5);

        // Guard: upgrade_to_bytes refuses Uniform(fill > 255) instead of silently truncating
        let mut wide = Chunk::Uniform(300);
        assert!(wide.upgrade_to_bytes().is_err());
        assert!(matches!(wide, Chunk::Uniform(300)));
        assert!(try_alloc_nibbles(16).is_err());
    }
}
