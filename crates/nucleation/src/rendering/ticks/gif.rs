//! A looping GIF whose frames are compressed in parallel.
//!
//! Choosing the 256 colours of a frame takes most of the time of a GIF export.
//! Frames do not depend on one another, so a batch is encoded on all threads,
//! each as a file of its own, and the frame blocks are then written in order.
//! The file is the one `GifEncoder` writes frame by frame.
use crate::rendering::RenderError;
use image::codecs::gif::{GifEncoder, Repeat};
use rayon::prelude::*;
use std::io::Write;

/// Pixels held back to fill a batch, at most.
const BATCH_BYTES: usize = 256 << 20;
const TRAILER: u8 = 0x3B;

pub(super) struct GifWriter<W: Write> {
    file: W,
    width: u32,
    height: u32,
    /// RGBA pixels and the delay in milliseconds.
    batch: Vec<(Vec<u8>, u32)>,
    batch_len: usize,
    started: bool,
}

impl<W: Write> GifWriter<W> {
    pub(super) fn new(file: W, width: u32, height: u32) -> Self {
        let frame_bytes = (width as usize * height as usize * 4).max(1);
        Self {
            file,
            width,
            height,
            batch: Vec::new(),
            batch_len: (BATCH_BYTES / frame_bytes).clamp(1, rayon::current_num_threads().max(1)),
            started: false,
        }
    }

    pub(super) fn push(&mut self, pixels: &[u8], delay_ms: u32) -> Result<(), RenderError> {
        self.batch.push((pixels.to_vec(), delay_ms));
        if self.batch.len() >= self.batch_len {
            self.write_batch()?;
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<W, RenderError> {
        self.write_batch()?;
        self.file.write_all(&[TRAILER]).map_err(RenderError::Io)?;
        Ok(self.file)
    }

    fn write_batch(&mut self) -> Result<(), RenderError> {
        let (width, height, started) = (self.width, self.height, self.started);
        let encoded = std::mem::take(&mut self.batch)
            .into_par_iter()
            .enumerate()
            .map(|(i, (pixels, delay_ms))| {
                encode_alone(pixels, width, height, delay_ms, i == 0 && !started)
            })
            .collect::<Result<Vec<_>, _>>()?;
        for frame in encoded {
            self.file.write_all(&frame).map_err(RenderError::Io)?;
            self.started = true;
        }
        Ok(())
    }
}

/// One frame's blocks, after the file header if it is the `first`.
fn encode_alone(
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    delay_ms: u32,
    first: bool,
) -> Result<Vec<u8>, RenderError> {
    let fail = |e: image::ImageError| RenderError::VideoEncode(e.to_string());
    let image = image::RgbaImage::from_raw(width, height, pixels)
        .ok_or_else(|| RenderError::VideoEncode("Invalid frame dimensions".into()))?;
    let delay = image::Delay::from_numer_denom_ms(delay_ms, 1);
    let mut bytes = Vec::new();
    let mut encoder = GifEncoder::new_with_speed(&mut bytes, 10);
    if first {
        encoder.set_repeat(Repeat::Infinite).map_err(fail)?;
    }
    encoder
        .encode_frame(image::Frame::from_parts(image, 0, 0, delay))
        .map_err(fail)?;
    drop(encoder);
    if bytes.pop() != Some(TRAILER) || bytes.len() < 13 {
        return Err(RenderError::VideoEncode("Incomplete GIF frame".into()));
    }
    if !first {
        // Signature and screen descriptor, then the global colour table, whose
        // presence and size are in the packed field at byte 10.
        let packed = bytes[10];
        let table = if packed & 0x80 != 0 { 3 << ((packed & 7) + 1) } else { 0 };
        bytes.drain(..13 + table);
    }
    Ok(bytes)
}

#[test]
fn parallel_frames_make_the_file_of_the_sequential_encoder() {
    let (width, height) = (24, 10);
    // More frames than a batch holds, with a changing picture and delay.
    let count = rayon::current_num_threads() as u32 * 2 + 3;
    let frame = |n: u32| -> (Vec<u8>, u32) {
        let pixels = (0..width * height).flat_map(|i| {
            let alpha = if (i + n).is_multiple_of(7) { 0 } else { 255 };
            [(i * 3 + n * 11) as u8, (i * n) as u8, (n * 40) as u8, alpha]
        });
        (pixels.collect(), 10 * (1 + n % 4))
    };
    for count in [1, 2, count] {
        let mut expected = Vec::new();
        let mut encoder = GifEncoder::new_with_speed(&mut expected, 10);
        encoder.set_repeat(Repeat::Infinite).unwrap();
        let mut writer = GifWriter::new(Vec::new(), width, height);
        for (pixels, delay_ms) in (0..count).map(frame) {
            writer.push(&pixels, delay_ms).unwrap();
            let image = image::RgbaImage::from_raw(width, height, pixels).unwrap();
            let delay = image::Delay::from_numer_denom_ms(delay_ms, 1);
            encoder
                .encode_frame(image::Frame::from_parts(image, 0, 0, delay))
                .unwrap();
        }
        drop(encoder);
        assert!(writer.finish().unwrap() == expected, "{count} frames");
    }
    let mut short = GifWriter::new(Vec::new(), 2, 2);
    assert!(short.push(&[0; 3], 10).and_then(|()| short.finish()).is_err());
}
