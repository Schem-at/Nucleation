//! Streaming Sponge schematic v2 export for standalone redstone examples.
pub fn export_tile(tile: &nucleation_hdl::Tile, path: &str) -> Result<u64, String> {
    use std::collections::{BTreeMap, HashMap};
    use std::io::Write;

    let cells = &tile.build.cells;
    let (lo, hi) = tile.build.bounds();
    let dx = (hi.0 - lo.0 + 1) as usize;
    let dy = (hi.1 - lo.1 + 1) as usize;
    let dz = (hi.2 - lo.2 + 1) as usize;
    if dx > i16::MAX as usize || dy > i16::MAX as usize || dz > i16::MAX as usize {
        return Err(format!(
            "schematic dimensions {dx}x{dy}x{dz} exceed Sponge v2 i16 limit"
        ));
    }

    // Build deterministic palette (`0 = minecraft:air`).
    let mut palette_map: BTreeMap<String, u32> = BTreeMap::new();
    palette_map.insert("minecraft:air".to_owned(), 0);
    let mut palette_vec: Vec<String> = vec!["minecraft:air".to_owned()];
    for state in cells.values() {
        if !palette_map.contains_key(state) {
            let id = palette_vec.len() as u32;
            palette_map.insert(state.clone(), id);
            palette_vec.push(state.clone());
        }
    }

    // Group non-air cells by `(y - lo.1, z - lo.2)` -> sorted `Vec<(x - lo.0, palette_id)>`
    // so streaming `(y, z, x)` emits long zero-air runs in O(non_air + dy*dz) time!
    let mut rows: HashMap<(usize, usize), Vec<(usize, u32)>> = HashMap::new();
    let mut extra_varint_bytes = 0usize;
    for (&(x, y, z), state) in cells {
        let id = palette_map[state];
        if id == 0 {
            continue;
        }
        if id >= 128 {
            let mut v = id;
            let mut n = 0usize;
            while v >= 0x80 {
                v >>= 7;
                n += 1;
            }
            extra_varint_bytes += n;
        }
        rows.entry(((y - lo.1) as usize, (z - lo.2) as usize))
            .or_default()
            .push(((x - lo.0) as usize, id));
    }
    for row in rows.values_mut() {
        row.sort_unstable_by_key(|&(x, _)| x);
    }

    let total_voxels = dx * dy * dz;
    let block_data_len = total_voxels + extra_varint_bytes;
    let block_data_len_i32 = i32::try_from(block_data_len)
        .map_err(|_| format!("BlockData size {block_data_len} exceeds NBT i32 limit"))?;

    // Pure-Rust streaming RFC 1952 Gzip + RFC 1951 fixed-Huffman RLE DEFLATE writer.
    struct GzipRleWriter<W: Write> {
        out: W,
        bit_buf: u64,
        bit_cnt: u32,
        crc: u32,
        isize: u32,
        run_byte: Option<u8>,
        run_len: usize,
        crc_table: [u32; 256],
    }

    impl<W: Write> GzipRleWriter<W> {
        fn new(mut out: W) -> Result<Self, String> {
            // RFC 1952 Gzip header (10 bytes)
            out.write_all(&[0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff])
                .map_err(|e| e.to_string())?;
            let mut crc_table = [0u32; 256];
            for (i, slot) in crc_table.iter_mut().enumerate() {
                let mut c = i as u32;
                for _ in 0..8 {
                    c = if (c & 1) != 0 {
                        0xEDB8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
                *slot = c;
            }
            let mut w = Self {
                out,
                bit_buf: 0,
                bit_cnt: 0,
                crc: 0xFFFF_FFFF,
                isize: 0,
                run_byte: None,
                run_len: 0,
                crc_table,
            };
            // DEFLATE block header: BFINAL=1 (1 bit), BTYPE=01 fixed Huffman (2 bits)
            w.put_bits(0b011, 3)?;
            Ok(w)
        }

        #[inline]
        fn put_bits(&mut self, bits: u32, n: u32) -> Result<(), String> {
            self.bit_buf |= u64::from(bits) << self.bit_cnt;
            self.bit_cnt += n;
            while self.bit_cnt >= 8 {
                let b = (self.bit_buf & 0xFF) as u8;
                self.out.write_all(&[b]).map_err(|e| e.to_string())?;
                self.bit_buf >>= 8;
                self.bit_cnt -= 8;
            }
            Ok(())
        }

        #[inline]
        fn put_huff(&mut self, code_msb: u32, len: u32) -> Result<(), String> {
            let rev = code_msb.reverse_bits() >> (32 - len);
            self.put_bits(rev, len)
        }

        #[inline]
        fn emit_lit(&mut self, b: u8) -> Result<(), String> {
            let sym = u32::from(b);
            if sym <= 143 {
                self.put_huff(0x30 + sym, 8)
            } else {
                self.put_huff(0x190 + (sym - 144), 9)
            }
        }

        fn emit_len_dist1(&mut self, len: usize) -> Result<(), String> {
            // RFC 1951 length code table (3..=258) + distance 1 (code 0, 5 bits `00000`).
            const BASE: [(usize, u32, u32); 29] = [
                (3, 257, 0),
                (4, 258, 0),
                (5, 259, 0),
                (6, 260, 0),
                (7, 261, 0),
                (8, 262, 0),
                (9, 263, 0),
                (10, 264, 0),
                (11, 265, 1),
                (13, 266, 1),
                (15, 267, 1),
                (17, 268, 1),
                (19, 269, 2),
                (23, 270, 2),
                (27, 271, 2),
                (31, 272, 2),
                (35, 273, 3),
                (43, 274, 3),
                (51, 275, 3),
                (59, 276, 3),
                (67, 277, 4),
                (83, 278, 4),
                (99, 279, 4),
                (115, 280, 4),
                (131, 281, 5),
                (163, 282, 5),
                (195, 283, 5),
                (227, 284, 5),
                (258, 285, 0),
            ];
            let mut idx = 0;
            while idx + 1 < BASE.len() && BASE[idx + 1].0 <= len {
                idx += 1;
            }
            let (base, sym, extra_bits) = BASE[idx];
            if sym <= 279 {
                self.put_huff(sym - 256, 7)?;
            } else {
                self.put_huff(0xC0 + (sym - 280), 8)?;
            }
            if extra_bits > 0 {
                self.put_bits((len - base) as u32, extra_bits)?;
            }
            // Distance 1 -> code 0 (5 zero bits, 0 extra bits)
            self.put_bits(0, 5)
        }

        fn flush_run(&mut self) -> Result<(), String> {
            let Some(b) = self.run_byte.take() else {
                return Ok(());
            };
            let mut rem = self.run_len;
            self.run_len = 0;
            if rem == 0 {
                return Ok(());
            }
            self.emit_lit(b)?;
            rem -= 1;
            while rem >= 3 {
                let chunk = rem.min(258);
                self.emit_len_dist1(chunk)?;
                rem -= chunk;
            }
            while rem > 0 {
                self.emit_lit(b)?;
                rem -= 1;
            }
            Ok(())
        }

        #[inline]
        fn update_crc_byte(&mut self, b: u8) {
            let idx = ((self.crc ^ u32::from(b)) & 0xFF) as usize;
            self.crc = self.crc_table[idx] ^ (self.crc >> 8);
            self.isize = self.isize.wrapping_add(1);
        }

        fn write_bytes(&mut self, data: &[u8]) -> Result<(), String> {
            for &b in data {
                self.update_crc_byte(b);
                if self.run_byte == Some(b) {
                    self.run_len += 1;
                } else {
                    self.flush_run()?;
                    self.run_byte = Some(b);
                    self.run_len = 1;
                }
            }
            Ok(())
        }

        fn write_zeros(&mut self, count: usize) -> Result<(), String> {
            if count == 0 {
                return Ok(());
            }
            for _ in 0..count {
                self.update_crc_byte(0);
            }
            if self.run_byte == Some(0) {
                self.run_len += count;
            } else {
                self.flush_run()?;
                self.run_byte = Some(0);
                self.run_len = count;
            }
            Ok(())
        }

        fn finish(mut self) -> Result<(), String> {
            self.flush_run()?;
            // End-of-block symbol 256 (7 zero bits)
            self.put_huff(0, 7)?;
            if self.bit_cnt > 0 {
                let b = (self.bit_buf & 0xFF) as u8;
                self.out.write_all(&[b]).map_err(|e| e.to_string())?;
            }
            let crc = !self.crc;
            self.out
                .write_all(&crc.to_le_bytes())
                .map_err(|e| e.to_string())?;
            self.out
                .write_all(&self.isize.to_le_bytes())
                .map_err(|e| e.to_string())?;
            self.out.flush().map_err(|e| e.to_string())
        }
    }

    // Build NBT header into a small buffer first.
    let mut hdr = Vec::with_capacity(4096);
    let nbt_str = |buf: &mut Vec<u8>, s: &str| {
        buf.extend_from_slice(&(s.len() as u16).to_be_bytes());
        buf.extend_from_slice(s.as_bytes());
    };
    // Root TAG_Compound("Schematic")
    hdr.push(10);
    nbt_str(&mut hdr, "Schematic");
    // TAG_Int("Version") = 2
    hdr.push(3);
    nbt_str(&mut hdr, "Version");
    hdr.extend_from_slice(&2i32.to_be_bytes());
    // TAG_Int("DataVersion") = 3953 (MC 1.21)
    hdr.push(3);
    nbt_str(&mut hdr, "DataVersion");
    hdr.extend_from_slice(&3953i32.to_be_bytes());
    // Width, Height, Length (TAG_Short)
    for (name, val) in [
        ("Width", dx as i16),
        ("Height", dy as i16),
        ("Length", dz as i16),
    ] {
        hdr.push(2);
        nbt_str(&mut hdr, name);
        hdr.extend_from_slice(&val.to_be_bytes());
    }
    // Offset (TAG_Int_Array)
    hdr.push(11);
    nbt_str(&mut hdr, "Offset");
    hdr.extend_from_slice(&3i32.to_be_bytes());
    hdr.extend_from_slice(&lo.0.to_be_bytes());
    hdr.extend_from_slice(&lo.1.to_be_bytes());
    hdr.extend_from_slice(&lo.2.to_be_bytes());
    // PaletteMax (TAG_Int)
    hdr.push(3);
    nbt_str(&mut hdr, "PaletteMax");
    hdr.extend_from_slice(&(palette_vec.len() as i32).to_be_bytes());
    // Palette (TAG_Compound)
    hdr.push(10);
    nbt_str(&mut hdr, "Palette");
    for (id, state) in palette_vec.iter().enumerate() {
        hdr.push(3);
        nbt_str(&mut hdr, state);
        hdr.extend_from_slice(&(id as i32).to_be_bytes());
    }
    hdr.push(0); // End Palette
                 // BlockData header (TAG_Byte_Array)
    hdr.push(7);
    nbt_str(&mut hdr, "BlockData");
    hdr.extend_from_slice(&block_data_len_i32.to_be_bytes());

    let file = std::fs::File::create(path).map_err(|e| format!("create {path}: {e}"))?;
    let mut gz = GzipRleWriter::new(std::io::BufWriter::new(file))?;
    gz.write_bytes(&hdr)?;

    // Stream BlockData in Sponge v2 `(y * length + z) * width + x` order!
    let mut vbuf = [0u8; 5];
    for y in 0..dy {
        for z in 0..dz {
            if let Some(row) = rows.get(&(y, z)) {
                let mut cur_x = 0usize;
                for &(x, id) in row {
                    if x > cur_x {
                        gz.write_zeros(x - cur_x)?;
                    }
                    let mut v = id;
                    let mut n = 0usize;
                    loop {
                        let mut byte = (v & 0x7F) as u8;
                        v >>= 7;
                        if v != 0 {
                            byte |= 0x80;
                        }
                        vbuf[n] = byte;
                        n += 1;
                        if v == 0 {
                            break;
                        }
                    }
                    gz.write_bytes(&vbuf[..n])?;
                    cur_x = x + 1;
                }
                if cur_x < dx {
                    gz.write_zeros(dx - cur_x)?;
                }
            } else {
                gz.write_zeros(dx)?;
            }
        }
    }

    // End root compound
    gz.write_bytes(&[0u8])?;
    gz.finish()?;

    let meta = std::fs::metadata(path).map_err(|e| format!("stat {path}: {e}"))?;
    Ok(meta.len())
}
