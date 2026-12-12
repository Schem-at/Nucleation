//! Sample inclusive, local block collision bounds at successive game tick ends.
//! The observer retains no world snapshots and never drains the simulation log.

use super::{Bounds, Simulation};
use mc_tick::StopReason;

/// Tick numbers are relative to the start of observation. An already clear
/// aperture must first be obstructed before an opening can be recorded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct ApertureMeasurement {
    pub initial_clear: bool,
    pub observed_ticks: u64,
    /// First obstruction, including the initial state at zero.
    pub first_blocked_tick: Option<u64>,
    /// First clear sample following an obstruction, even a short-lived gap.
    pub first_clear_tick: Option<u64>,
    /// Beginning of the final clear interval if it has the requested length.
    /// None when the aperture never opened, closed again, or ran out of time.
    pub stable_clear_tick: Option<u64>,
    pub clear_streak: u64,
    pub required_ticks: u64,
}

/// Online observer for a passage. Feed every tick, including ticks with no
/// block writes. The moving collision shapes can change during those ticks.
pub struct ApertureWatch {
    bounds: Bounds,
    started: u64,
    reading: ApertureMeasurement,
}

impl ApertureWatch {
    /// Observe the current state as tick zero. Entities do not count as blocks.
    pub fn new(sim: &Simulation, bounds: Bounds, required_ticks: u64) -> Result<Self, String> {
        if let Some(reason) = sim.refusal() {
            return Err(reason.to_owned());
        }
        if required_ticks == 0 {
            return Err("clearance needs at least one consecutive tick".into());
        }
        let world = sim.world().bounds();
        if !world.contains(bounds.min)
            || !world.contains(bounds.max)
            || bounds.min.x > bounds.max.x
            || bounds.min.y > bounds.max.y
            || bounds.min.z > bounds.max.z
        {
            return Err("invalid aperture or aperture outside simulation".into());
        }
        let initial_clear = !sim.has_block_collision(bounds);
        Ok(Self {
            bounds,
            started: sim.tick_count(),
            reading: ApertureMeasurement {
                initial_clear,
                first_blocked_tick: (!initial_clear).then_some(0),
                required_ticks,
                ..Default::default()
            },
        })
    }

    /// Read without advancing the simulation.
    pub fn reading(&self) -> ApertureMeasurement {
        self.reading
    }

    /// Call once after each successful step. Gaps, duplicate samples and
    /// restores across observation times must not produce a fictitious record.
    pub fn observe(&mut self, sim: &Simulation) -> Result<(), String> {
        let next = self.reading.observed_ticks + 1;
        if sim.tick_count().checked_sub(self.started) != Some(next) {
            return Err("aperture watch requires consecutive tick ends".into());
        }
        self.reading.observe(!sim.has_block_collision(self.bounds));
        Ok(())
    }
}

impl ApertureMeasurement {
    fn observe(&mut self, clear: bool) {
        self.observed_ticks += 1;
        if !clear {
            self.first_blocked_tick.get_or_insert(self.observed_ticks);
            self.clear_streak = 0;
            self.stable_clear_tick = None;
        } else if self.first_blocked_tick.is_some() {
            self.first_clear_tick.get_or_insert(self.observed_ticks);
            self.clear_streak += 1;
            if self.clear_streak == self.required_ticks {
                self.stable_clear_tick = Some(self.observed_ticks - self.clear_streak + 1);
            }
        }
    }
}

/// Advance the live simulation exactly `ticks` game ticks and report clearance.
/// Call after the input. The first completed tick is +1. Invalid parameters
/// leave the simulation untouched. A simulation stop is an error, not a timeout.
pub fn measure_aperture(
    sim: &mut Simulation,
    bounds: Bounds,
    ticks: u64,
    required_ticks: u64,
) -> Result<ApertureMeasurement, String> {
    if ticks < required_ticks {
        return Err("observation window is shorter than the required clear interval".into());
    }
    let mut watch = ApertureWatch::new(sim, bounds, required_ticks)?;
    for _ in 0..ticks {
        let reason = sim.step();
        if let Some(detail) = sim.refusal() {
            return Err(detail.to_owned());
        }
        if reason != StopReason::Completed {
            return Err(format!(
                "simulation stopped at tick {} ({reason:?})",
                sim.tick_count()
            ));
        }
        watch.observe(sim)?;
    }
    Ok(watch.reading())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_brief_clearance_or_reclosure_cannot_win() {
        let mut m = ApertureMeasurement {
            initial_clear: true,
            required_ticks: 2,
            ..Default::default()
        };
        for clear in [true, true, false, true, false, true, true] {
            m.observe(clear);
        }
        assert_eq!(m.first_blocked_tick, Some(3));
        assert_eq!(m.first_clear_tick, Some(4));
        assert_eq!(m.stable_clear_tick, Some(6));
        m.observe(false);
        assert_eq!(m.stable_clear_tick, None);
    }
}
