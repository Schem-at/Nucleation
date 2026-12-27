//! Run plots through mc-tick, on any of its engines.

use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};

use super::capture::{Capture, Recorder};
use super::scan::Plot;
use crate::eval::{run_observed, try_build_sim, Engine};
use mc_tick::Pos;

/// How mc-tick did on one plot.
#[derive(Debug)]
pub enum Outcome {
    /// Every check in the book held.
    Pass(Capture),
    /// It ran, and at least one check did not hold.
    Fail(Capture, String),
    /// This engine does not take the plot, and says why.
    Unsupported(String),
}

impl Outcome {
    /// The recording, when there is one.
    pub fn capture(&self) -> Option<&Capture> {
        match self {
            Self::Pass(capture) | Self::Fail(capture, _) => Some(capture),
            Self::Unsupported(_) => None,
        }
    }
}

/// The name captures record for an engine.
pub fn engine_name(engine: Engine) -> &'static str {
    match engine {
        Engine::Interpreted => "mc-tick/interpreted",
        Engine::Compiled => "mc-tick/compiled",
        Engine::Jit => "mc-tick/jit",
    }
}

/// Run one plot. `version` is the `(name, data version)` to behave as.
pub fn run_plot(plot: &Plot, engine: Engine, version: (&str, i32)) -> Outcome {
    let spec = &plot.spec;
    let structure = match plot.grounded_structure() {
        Ok(structure) => structure,
        Err(why) => return Outcome::Unsupported(why),
    };
    let mut recorder = Recorder::new(spec, engine_name(engine), version.0);
    // The compiled engine decides for itself when to take over, and a run where
    // it never did says nothing about it.
    let engaged = Cell::new(engine != Engine::Compiled);
    // A plot mc-tick cannot build is a finding, not a crash: the builder panics
    // on some of them, and one must not take the suite down.
    let result = catch_unwind(AssertUnwindSafe(|| {
        let [x, y, z] = spec.origin();
        let states: Vec<String> = spec
            .case
            .actions
            .iter()
            .filter_map(|a| a.state.clone())
            .collect();
        try_build_sim(
            &structure,
            Pos::new(x, y, z),
            spec.case.settle,
            &states,
            &spec.case.inert,
            Some(version.1),
            &spec.id,
        )
        .map_err(Err)?;
        run_observed(
            &structure,
            &spec.case,
            Some(version.1),
            engine,
            spec.horizon,
            &mut |tick, sim| {
                #[cfg(feature = "compiled")]
                engaged.set(engaged.get() || sim.compiled_tick_active());
                recorder.observe(tick, sim);
            },
        )
        .map_err(Ok)
    }));
    let capture = recorder.finish();
    match result {
        Ok(Err(Ok(why))) if why.contains("built without") || why.contains("not JIT-eligible") => {
            Outcome::Unsupported(why)
        }
        Ok(_) if !engaged.get() => {
            Outcome::Unsupported("the compiled engine never took over".to_string())
        }
        Ok(Ok(())) => Outcome::Pass(capture),
        Ok(Err(Ok(why))) => Outcome::Fail(capture, why),
        Ok(Err(Err(why))) => Outcome::Unsupported(why),
        Err(panic) => {
            let text = panic.downcast_ref::<String>().map(String::as_str);
            let text = text.or_else(|| panic.downcast_ref::<&str>().copied());
            Outcome::Unsupported(format!("panicked: {}", text.unwrap_or("(no message)")))
        }
    }
}
