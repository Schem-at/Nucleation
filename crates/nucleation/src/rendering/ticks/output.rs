//! Sample the shared scene lazily. Images and movies use the same frame path.
use super::{camera_at, CameraKey, TickMovie, TickReport};
use crate::rendering::{
    render_animation_stream_iter,
    video::{temporary_output_path, VideoEncoder},
    RenderConfig, RenderError, VideoConfig,
};
use font8x8::{UnicodeFonts, BASIC_FONTS};
use std::{fs, io::Write, path::Path};

/// Presentation settings, independent of simulation and recording.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Playback {
    pub fps: f64,
    pub tick_ms: f64,
    pub speed: f64,
    pub hold_start_ms: u32,
    pub hold_end_ms: u32,
    pub overlay: bool,
    pub camera: Vec<CameraKey>,
    /// Simulation time of a PNG still. Fractions show the stroke in progress.
    pub poster_tick: Option<f64>,
}
impl Default for Playback {
    fn default() -> Self {
        Self {
            fps: 60.,
            tick_ms: 50.,
            speed: 1.,
            hold_start_ms: 0,
            hold_end_ms: 0,
            overlay: false,
            camera: Vec::new(),
            poster_tick: None,
        }
    }
}

impl Playback {
    pub(crate) fn prepare(
        &self,
        config: &RenderConfig,
        ticks: u64,
        output: &Path,
    ) -> Result<(String, usize, Vec<CameraKey>), String> {
        let o = self;
        let ext = output
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "png" | "mp4" | "mov" | "gif" | "webm") {
            return Err("Expected PNG, GIF, MP4, MOV or WebM".into());
        }
        if ext == "gif" && o.fps > 100. {
            return Err("GIF timing is limited to 100 fps".into());
        }
        let poster = ext == "png";
        let frames = o.frame_count(ticks, poster)?;
        if !(1..=8192).contains(&config.width)
            || !(1..=8192).contains(&config.height)
            || ![config.yaw, config.pitch, config.zoom]
                .iter()
                .all(|x| x.is_finite())
            || config.zoom <= 0.
        {
            return Err("Invalid camera or image size (1..8192)".into());
        }
        let mut keys = o.camera.clone();
        keys.sort_by_key(|k| k.tick);
        if keys
            .iter()
            .any(|k| k.tick > ticks || k.values.iter().any(|v| !v.is_finite()) || k.values[2] <= 0.)
            || keys.windows(2).any(|w| w[0].tick == w[1].tick)
        {
            return Err(
                "Camera keys need unique ticks in range, finite values and positive zoom".into(),
            );
        }
        if keys.first().is_some_and(|k| k.tick > 0) {
            keys.insert(
                0,
                CameraKey {
                    tick: 0,
                    values: [config.yaw, config.pitch, config.zoom, 0., 0., 0.],
                },
            );
        }
        let (width, height) = (config.width, config.height);
        if ext == "mp4"
            && (width % 2 != 0 || height % 2 != 0 || config.background.is_some_and(|c| c[3] < 1.))
        {
            return Err("MP4 needs even dimensions and an opaque background".into());
        }
        Ok((ext, frames, keys))
    }

    fn frame_count(&self, ticks: u64, poster: bool) -> Result<usize, String> {
        if !self.fps.is_finite()
            || !(1.0..=240.).contains(&self.fps)
            || !self.speed.is_finite()
            || self.speed <= 0.
            || !self.tick_ms.is_finite()
            || self.tick_ms <= 0.
        {
            return Err("Use 1..240 fps and positive finite tick_ms and speed".into());
        }
        if let Some(t) = self.poster_tick {
            if !poster || !t.is_finite() || t < 0. || t > ticks as f64 {
                return Err("poster_tick needs a PNG and must be within the recording".into());
            }
        }
        if poster {
            return Ok(1);
        }
        let ms = ticks as f64 * self.tick_ms / self.speed
            + f64::from(self.hold_start_ms)
            + f64::from(self.hold_end_ms);
        let frames = (ms * self.fps / 1000.).ceil();
        if !(1.0..=200_000.).contains(&frames) {
            return Err("Expected between 1 and 200000 frames".into());
        }
        Ok(frames as usize)
    }
    // Keep input markers legible even at time-lapse speeds.
    fn show_input(&self, at: u64, now: f64) -> bool {
        let elapsed = now - at as f64;
        elapsed >= 0. && (elapsed < 10. || elapsed * self.tick_ms / self.speed < 500.)
    }

    fn before_input(&self, index: usize, poster: bool) -> bool {
        if poster {
            self.poster_tick == Some(0.)
        } else {
            (index as f64 * 1000.) < f64::from(self.hold_start_ms) * self.fps
        }
    }
    fn time(&self, index: usize, ticks: u64, poster: bool) -> f64 {
        if poster {
            return self.poster_tick.unwrap_or(ticks as f64);
        }
        let ms = index as f64 * 1000. / self.fps - f64::from(self.hold_start_ms);
        (ms * self.speed / self.tick_ms).clamp(0., ticks as f64)
    }
}

impl TickMovie {
    /// Export PNG, GIF, H.264 MP4, VP9 WebM or ProRes MOV. GIFs stream
    /// directly to disk. Only video containers require the external FFmpeg.
    pub fn render_to_file(
        &self,
        config: &RenderConfig,
        playback: &Playback,
        output: &Path,
        ffmpeg: Option<&Path>,
    ) -> Result<TickReport, String> {
        let o = playback;
        let ticks = self.plan.ticks;
        let (ext, frames, keys) = o.prepare(config, ticks, output)?;
        let poster = ext == "png";
        let (width, height) = (config.width, config.height);
        let samples = (0..frames).map(|i| {
            self.frame(
                i as f64 * 1000. / o.fps,
                o.time(i, ticks, poster),
                o.before_input(i, poster),
                &keys,
                config,
            )
        });
        let stream = |sink: &mut dyn FnMut(usize, &[u8]) -> Result<(), RenderError>| {
            let mut canvas = Vec::new();
            render_animation_stream_iter(&self.meshes, samples, config, None, |index, pixels| {
                if !o.overlay {
                    return sink(index, pixels);
                }
                canvas.clear();
                canvas.extend_from_slice(pixels);
                let time = o.time(index, ticks, poster);
                let tick = time.floor() as u64;
                let input = self
                    .plan
                    .actions
                    .iter()
                    .filter(|a| a.tick <= tick)
                    .max_by_key(|a| a.tick);
                let mut caption = format!("TICK {tick:04}");
                if let Some(at) = self
                    .aperture
                    .and_then(|a| a.stable_clear_tick)
                    .filter(|at| tick >= *at)
                {
                    caption += &format!("  CLEAR @ {at}");
                } else if let Some(a) =
                    input.filter(|a| !o.before_input(index, poster) && o.show_input(a.tick, time))
                {
                    caption += &format!("  INPUT @ {}", a.tick);
                }
                overlay(&mut canvas, width, height, &caption, time / ticks as f64);
                sink(index, &canvas)
            })
            .map_err(|e| e.to_string())
        };
        match ext.as_str() {
            "png" | "gif" => {
                let temp = temporary_output_path(output);
                let file = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&temp)
                    .map_err(|e| e.to_string())?;
                let mut file = std::io::BufWriter::new(file);
                let write = || -> Result<(), String> {
                    if poster {
                        stream(&mut |_, pixels| {
                            let png = crate::rendering::encode_png(pixels, width, height)?;
                            file.write_all(&png).map_err(RenderError::Io)
                        })?;
                    } else {
                        use image::codecs::gif::{GifEncoder, Repeat};
                        let mut encoder = GifEncoder::new_with_speed(&mut file, 10);
                        encoder
                            .set_repeat(Repeat::Infinite)
                            .map_err(|e| e.to_string())?;
                        stream(&mut |i, pixels| {
                            // GIF stores centiseconds. Round boundaries to avoid accumulated drift.
                            let boundary = |n: usize| (n as f64 * 100. / o.fps).round() as u32;
                            let delay = image::Delay::from_numer_denom_ms(
                                (boundary(i + 1) - boundary(i)) * 10,
                                1,
                            );
                            let rgba = image::RgbaImage::from_raw(width, height, pixels.to_vec())
                                .ok_or_else(|| {
                                RenderError::VideoEncode("Invalid frame dimensions".into())
                            })?;
                            encoder
                                .encode_frame(image::Frame::from_parts(rgba, 0, 0, delay))
                                .map_err(|e| RenderError::VideoEncode(e.to_string()))
                        })?;
                    }
                    file.flush().map_err(|e| e.to_string())?;
                    drop(file);
                    fs::rename(&temp, output).map_err(|e| e.to_string())
                };
                if let Err(e) = write() {
                    let _ = fs::remove_file(temp);
                    return Err(e);
                }
            }
            "mp4" | "webm" | "mov" => {
                let mut video = match ext.as_str() {
                    "webm" => VideoConfig::vp9_alpha(o.fps),
                    "mov" => VideoConfig::prores_4444(o.fps),
                    _ => VideoConfig::h264(o.fps),
                }?;
                if let Some(path) = ffmpeg {
                    video.set_ffmpeg_path(path);
                }
                let mut encoder = VideoEncoder::start(&video, width, height, output)
                    .map_err(|e| e.to_string())?;
                stream(&mut |_, pixels| encoder.write_frame(pixels))?;
                encoder.finish().map_err(|e| e.to_string())?;
            }
            _ => return Err("Choose .mp4, .webm, .mov, .gif or .png".into()),
        }
        Ok(TickReport {
            ticks,
            warmup: self.plan.warmup,
            quiescent: self.terminal.is_quiescent(),
            input_origin: self.offset,
            world_origin: self.world_origin,
            frames,
            fps: o.fps,
            tick_ms: o.tick_ms / o.speed,
            meshes: self.meshes.len(),
            entities: self.tracks.len(),
            spans: self.spans.iter().map(Vec::len).sum(),
            aperture: self.aperture,
            camera_start: camera_at(&keys, 0., config),
            camera_end: camera_at(&keys, ticks as f64, config),
        })
    }
}

// Small opaque label in the safe margin. No font files or desktop services.
fn overlay(rgba: &mut [u8], width: u32, height: u32, caption: &str, progress: f64) {
    let scale = (height / 260)
        .clamp(1, 5)
        .min((width / (caption.len() as u32 * 8 + 18)).max(1));
    let w = (caption.len() as u32 * 8 + 10) * scale;
    let h = 18 * scale;
    let margin = 6 * scale;
    if height < h + margin || width < margin + w {
        return;
    }
    let y0 = height - h - margin;
    let mut put = |x: u32, y: u32, color: [u8; 4]| {
        let i = (((y + y0) * width + x + margin) * 4) as usize;
        rgba[i..i + 4].copy_from_slice(&color);
    };
    let accent = if caption.contains("INPUT") {
        [255, 190, 95, 255]
    } else {
        [85, 230, 196, 255]
    };
    for y in 0..h {
        for x in 0..w {
            let dx = (2 * scale).saturating_sub(x.min(w - 1 - x));
            let dy = (2 * scale).saturating_sub(y.min(h - 1 - y));
            if dx * dx + dy * dy <= 4 * scale * scale {
                put(
                    x,
                    y,
                    if y >= h - 2 * scale && (x as f64) < progress * w as f64 {
                        accent
                    } else {
                        [17, 29, 45, 255]
                    },
                );
            }
        }
    }
    for (i, c) in caption.chars().enumerate() {
        if let Some(glyph) = BASIC_FONTS.get(c) {
            for (j, r) in glyph.iter().enumerate() {
                for k in 0..8 {
                    if r & (1 << k) != 0 {
                        for y in 0..scale {
                            for x in 0..scale {
                                put(
                                    (5 + i as u32 * 8 + k) * scale + x,
                                    (4 + j as u32) * scale + y,
                                    if i < 10 { [247, 249, 253, 255] } else { accent },
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn speed_and_holds_have_independent_clocks() {
        let p = Playback {
            fps: 40.,
            speed: 2.,
            hold_start_ms: 100,
            hold_end_ms: 200,
            ..Default::default()
        };
        assert_eq!(p.frame_count(20, false).unwrap(), 32);
        assert_eq!(p.time(3, 20, false), 0.);
        assert!(p.before_input(3, false));
        assert!(!p.before_input(4, false));
        assert!(!Playback::default().before_input(0, false));
        assert!(p.show_input(10, 29.9));
        assert!(!p.show_input(10, 30.0));
        assert_eq!(p.time(7, 20, false), 3.);
        assert_eq!(p.time(31, 20, false), 20.);
        assert_eq!(p.frame_count(20, true).unwrap(), 1);
        assert!(Playback {
            speed: 0.,
            ..p.clone()
        }
        .frame_count(20, false)
        .is_err());
        assert!(Playback {
            poster_tick: Some(21.),
            ..p
        }
        .frame_count(20, true)
        .is_err());
    }
    #[test]
    fn annotation_never_overflows_small_targets() {
        for (w, h) in [(1, 1), (13, 24), (300, 220), (1024, 512)] {
            let mut pixels = vec![0; (w * h * 4) as usize];
            overlay(&mut pixels, w, h, "TICK 0101  CLEAR @ 101", 0.5);
            assert_eq!(pixels.iter().any(|&b| b != 0), w >= 300);
        }
    }
}
