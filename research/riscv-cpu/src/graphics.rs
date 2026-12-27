//! The screen.

/// Side of the screen in pixels.
pub const SIZE: i32 = 128;

/// A picture as a binary PBM file, in which 1 is a lit pixel.
pub fn pbm(screen: &[bool]) -> Vec<u8> {
    let byte = |bits: &[bool]| bits.iter().fold(0, |b, &on| b << 1 | u8::from(on));
    let mut file = format!("P4\n{SIZE} {SIZE}\n").into_bytes();
    file.extend(screen.chunks(8).map(byte));
    file
}
