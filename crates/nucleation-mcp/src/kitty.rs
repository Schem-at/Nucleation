//! Kitty Graphics Protocol PNG encoder (chunked APC escape sequences).
//!
//! Lets local Kitty / Ghostty / WezTerm terminals display rendered PNGs
//! directly without external viewers, while keeping protocol responses optional.

use base64::Engine as _;

const CHUNK_SIZE: usize = 4096;

/// Encode raw PNG bytes as a Kitty Graphics Protocol escape sequence string.
///
/// Uses `a=T` (transmit and display), `f=100` (PNG), `t=d` (direct base64 data),
/// and `m=1`/`m=0` chunking at 4096 bytes per APC frame.
pub fn encode_png(png_bytes: &[u8]) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes);
    let bytes = b64.as_bytes();
    if bytes.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(b64.len() + (b64.len() / CHUNK_SIZE + 1) * 32);
    let mut offset = 0usize;
    let mut first = true;
    while offset < bytes.len() {
        let end = (offset + CHUNK_SIZE).min(bytes.len());
        let more = if end < bytes.len() { 1 } else { 0 };
        let chunk = std::str::from_utf8(&bytes[offset..end]).unwrap_or("");
        if first {
            out.push_str(&format!("\x1b_Ga=T,f=100,t=d,q=2,m={more};{chunk}\x1b\\"));
            first = false;
        } else {
            out.push_str(&format!("\x1b_Gm={more};{chunk}\x1b\\"));
        }
        offset = end;
    }
    out
}

/// Write a Kitty Graphics Protocol image directly to a TTY path (e.g. `/dev/tty`),
/// returning the number of bytes written.
pub fn write_png_to_tty(png_bytes: &[u8], tty_path: &str) -> Result<usize, String> {
    use std::io::Write;
    let payload = encode_png(png_bytes);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .open(tty_path)
        .map_err(|e| format!("open tty {tty_path}: {e}"))?;
    f.write_all(payload.as_bytes())
        .and_then(|_| f.write_all(b"\n"))
        .and_then(|_| f.flush())
        .map_err(|e| format!("write tty {tty_path}: {e}"))?;
    Ok(payload.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_chunked_kitty_apc() {
        let fake_png = vec![0x89u8; 4000];
        let seq = encode_png(&fake_png);
        assert!(seq.starts_with("\x1b_Ga=T,f=100,t=d,q=2,m=1;"));
        assert!(seq.ends_with("\x1b\\"));
        assert!(seq.contains("\x1b_Gm=0;"));
    }
}
