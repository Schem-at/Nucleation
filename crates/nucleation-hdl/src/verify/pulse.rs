//! Per-game-tick digital pulse checks. A capture includes tick zero, at
//! launch. A pulse occupies [rise, fall). No settling or edge interpolation.
use super::Sim;
use crate::hardware::Point;

/// An active interval. A missing falling edge means the capture ended high.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interval {
    /// First active sample relative to launch.
    pub rise: usize,
    /// First inactive sample after the rise.
    pub fall: Option<usize>,
}

/// One physical probe, with all glitches preserved in temporal order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lane {
    /// Point in tile coordinates.
    pub point: Point,
    /// All intervals differing from the idle state.
    pub pulses: Vec<Interval>,
}

/// Result of comparing a sampled bus against a single rectangular pulse.
/// Several diagnoses can apply simultaneously. Bit zero is the first pin.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    /// Expected bits that never asserted.
    pub missing: u64,
    /// Idle bits that asserted.
    pub unexpected: u64,
    /// Bits with multiple intervals.
    pub split: u64,
    /// Bits with a completed interval of the wrong length.
    pub distorted: u64,
    /// Bits high at the end of the capture.
    pub open: u64,
    /// Expected bits whose first edge was at the wrong time.
    pub shifted: u64,
    /// Earliest and latest observed first edge of expected bits.
    pub window: Option<(usize, usize)>,
    /// First mismatching tick and XOR mask, including pre/post glitches.
    pub first_error: Option<(usize, u64)>,
    /// Physical traces, in pin order.
    pub lanes: Vec<Lane>,
}

impl Report {
    /// Strict equality for the entire capture.
    pub fn passed(&self) -> bool {
        self.first_error.is_none()
    }
    /// Spread of the first edges of responding, expected lanes.
    pub fn skew(&self) -> Option<usize> {
        self.window.map(|(lo, hi)| hi - lo)
    }
}

/// Compare physical samples against a pulse from an arbitrary idle word.
/// Require a sample past the expected trailing edge so a truncated test
/// cannot pass. Use this with a held-input reference to localize internal
/// failures, including active-low nets.
pub fn analyze(
    pins: &[Point],
    samples: &[u64],
    idle: u64,
    active: u64,
    rise: usize,
    width: usize,
) -> Result<Report, String> {
    let fall = rise.checked_add(width).ok_or("pulse time overflow")?;
    if !(1..=64).contains(&pins.len()) || width == 0 || samples.len() <= fall {
        return Err(
            "need 1..64 probes, positive width and samples through the falling edge".into(),
        );
    }
    let mask = u64::MAX >> (64 - pins.len());
    if (idle | active) & !mask != 0 || samples.iter().any(|&v| v & !mask != 0) {
        return Err("word exceeds probe width".into());
    }
    let mut r = Report::default();
    for (t, &v) in samples.iter().enumerate() {
        let want = if (rise..fall).contains(&t) {
            active
        } else {
            idle
        };
        if v != want {
            r.first_error.get_or_insert((t, v ^ want));
        }
    }
    for (i, &point) in pins.iter().enumerate() {
        let bit = 1u64 << i;
        let mut pulses = Vec::new();
        let mut start = None;
        for (t, &v) in samples.iter().enumerate() {
            if (v ^ idle) & bit != 0 {
                start.get_or_insert(t);
            } else if let Some(at) = start.take() {
                pulses.push(Interval {
                    rise: at,
                    fall: Some(t),
                });
                if t - at != width {
                    r.distorted |= bit;
                }
            }
        }
        if let Some(at) = start {
            pulses.push(Interval {
                rise: at,
                fall: None,
            });
            r.open |= bit;
        }
        if pulses.len() > 1 {
            r.split |= bit;
        }
        if (active ^ idle) & bit == 0 {
            if !pulses.is_empty() {
                r.unexpected |= bit;
            }
        } else if let Some(p) = pulses.first() {
            if p.rise != rise {
                r.shifted |= bit;
            }
            let (lo, hi) = r.window.unwrap_or((p.rise, p.rise));
            r.window = Some((lo.min(p.rise), hi.max(p.rise)));
        } else {
            r.missing |= bit;
        }
        r.lanes.push(Lane { point, pulses });
    }
    Ok(r)
}

/// Read a digital bus in tile coordinates. Reject unsupported blocks instead
/// of silently treating a misplaced probe as a dead signal.
pub fn sample(sim: &Sim, pins: &[Point]) -> Result<u64, String> {
    if !(1..=64).contains(&pins.len()) {
        return Err("need 1..64 probes".into());
    }
    let mut word = 0;
    for (i, &(x, y, z)) in pins.iter().enumerate() {
        let state = sim.block(x, y, z);
        let high = if state.starts_with("minecraft:redstone_wire[") {
            sim.on(x, y, z)
        } else if let Some(on) = sim.powered(x, y, z) {
            on
        } else if let Some(lit) = super::prop(state, "lit") {
            lit == "true"
        } else {
            return Err(format!("unsupported probe ({x},{y},{z}) {state}"));
        };
        word |= (high as u64) << i;
    }
    Ok(word)
}

/// Export a deterministic digital waveform for GTKWave and other VCD viewers.
/// One nanosecond on the viewer axis represents one game tick.
pub fn vcd(pins: &[Point], samples: &[u64]) -> Result<String, String> {
    use std::fmt::Write;
    if !(1..=64).contains(&pins.len())
        || samples.is_empty()
        || samples
            .iter()
            .any(|v| v & !(u64::MAX >> (64 - pins.len())) != 0)
    {
        return Err("invalid waveform width or empty capture".into());
    }
    let mut out = String::from("$timescale 1 ns $end\n$scope module probes $end\n");
    for (i, (x, y, z)) in pins.iter().enumerate() {
        writeln!(out, "$var wire 1 p{i} bit{i}_{x}_{y}_{z} $end").unwrap();
    }
    out.push_str("$upscope $end\n$enddefinitions $end\n");
    for (t, &word) in samples.iter().enumerate() {
        writeln!(out, "#{t}").unwrap();
        for i in 0..pins.len() {
            if t == 0 || (samples[t - 1] ^ word) & (1 << i) != 0 {
                writeln!(out, "{}p{i}", (word >> i) & 1).unwrap();
            }
        }
    }
    Ok(out)
}

/// A single point that differed from its held-input reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Divergence {
    /// Name supplied by the caller.
    pub name: String,
    /// Scheduled arrival in game ticks from launch.
    pub rise: usize,
    /// Signal state with the launch held indefinitely.
    pub active: bool,
    /// Full diagnosis and physical coordinates.
    pub report: Report,
}

/// Learn the before and after levels of digital probes on a combinational
/// circuit. Replay the same input as a pulse, then return every mismatch in
/// order of first failing game tick. The drive closure sets idle (false) or
/// active (true) inputs without advancing time. Each reference must settle
/// inside the horizon. Use an independent arithmetic check as well, since a
/// permanently broken gate can give the same wrong answer on both runs.
pub fn characterize(
    sim: &mut Sim,
    probes: &[(String, Point, usize)],
    width: usize,
    horizon: usize,
    mut drive: impl FnMut(&mut Sim, bool),
) -> Result<Vec<Divergence>, String> {
    if probes.is_empty()
        || width == 0
        || width > horizon
        || probes.iter().any(|(_, _, rise)| *rise > horizon - width)
    {
        return Err("supply probes and capture through every expected falling edge".into());
    }
    let read = |s: &Sim| {
        probes
            .iter()
            .map(|(_, p, _)| sample(s, &[*p]))
            .collect::<Result<Vec<_>, _>>()
    };
    let mut reference = |active| {
        drive(sim, active);
        if !sim.settle(horizon as u64) {
            return Err("held reference did not settle".to_string());
        }
        read(sim)
    };
    let idle = reference(false)?;
    let active = reference(true)?;
    if reference(false)? != idle {
        return Err("probes did not return to idle before the pulse".into());
    }
    let mut traces = vec![Vec::new(); probes.len()];
    for t in 0..=horizon {
        if t > 0 {
            sim.run_gt(1);
        }
        if t == 0 || t == width {
            drive(sim, t == 0);
        }
        for (v, level) in traces.iter_mut().zip(read(sim)?) {
            v.push(level);
        }
    }
    let mut faults = Vec::new();
    for (i, (name, p, rise)) in probes.iter().enumerate() {
        let report = analyze(&[*p], &traces[i], idle[i], active[i], *rise, width)?;
        if !report.passed() {
            faults.push(Divergence {
                name: name.clone(),
                rise: *rise,
                active: active[i] != 0,
                report,
            });
        }
    }
    faults.sort_by_key(|f| f.report.first_error);
    Ok(faults)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn glitches_and_skew() {
        let p = [(0, 0, 0); 5];
        let r = analyze(&p, &[0, 1, 3, 2, 9, 16], 0, 7, 1, 2).unwrap();
        assert_eq!(
            (
                r.missing,
                r.unexpected,
                r.split,
                r.distorted,
                r.open,
                r.shifted
            ),
            (4, 24, 1, 9, 16, 2)
        );
        assert_eq!(r.first_error, Some((1, 6)));
        assert_eq!(r.skew(), Some(1));
        assert!(!r.passed());
        assert!(analyze(&p, &[31, 0, 0, 31], 31, 0, 1, 2).unwrap().passed());
        assert!(analyze(&p, &[0, 1, 1], 0, 1, 1, 2).is_err());
        assert!(vcd(&p, &[0, 1, 1, 0]).unwrap().ends_with("#3\n0p0\n"));
    }
}
