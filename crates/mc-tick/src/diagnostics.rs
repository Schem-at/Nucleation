//! Diagnostic options are sampled once per process, on first use.
use std::ffi::{OsStr, OsString};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

macro_rules! diag_flag {
    ($fn_name:ident, $env_name:literal) => {
        #[inline]
        pub(crate) fn $fn_name() -> Option<&'static OsStr> {
            static SLOT: OnceLock<Option<OsString>> = OnceLock::new();
            SLOT.get_or_init(|| std::env::var_os($env_name)).as_deref()
        }
    };
}

diag_flag!(trace_events, "MC_TICK_TRACE_EVENTS");
diag_flag!(trace_line, "MC_TICK_TRACE_LINE");
diag_flag!(trace_notify, "MC_TICK_TRACE_NOTIFY");
diag_flag!(trace_power, "MC_TICK_TRACE_POWER");
diag_flag!(trace_reach, "MC_TICK_TRACE_REACH");
diag_flag!(trace_retract, "MC_TICK_TRACE_RETRACT");
diag_flag!(trace_sched, "MC_TICK_TRACE_SCHED");
diag_flag!(trace_schedule, "MC_TICK_TRACE_SCHEDULE");
diag_flag!(trace_shove, "MC_TICK_TRACE_SHOVE");
diag_flag!(trace_side, "MC_TICK_TRACE_SIDE");
diag_flag!(trace_updates, "MC_TICK_TRACE_UPDATES");
diag_flag!(trace_write, "MC_TICK_TRACE_WRITE");
diag_flag!(debug_comparator, "MC_TICK_DEBUG_COMPARATOR");

const BIT_EVENTS: u32 = 1 << 0;
const BIT_LINE: u32 = 1 << 1;
const BIT_NOTIFY: u32 = 1 << 2;
const BIT_POWER: u32 = 1 << 3;
const BIT_REACH: u32 = 1 << 4;
const BIT_RETRACT: u32 = 1 << 5;
const BIT_SCHED: u32 = 1 << 6;
const BIT_SCHEDULE: u32 = 1 << 7;
const BIT_SHOVE: u32 = 1 << 8;
const BIT_SIDE: u32 = 1 << 9;
const BIT_UPDATES: u32 = 1 << 10;
const BIT_WRITE: u32 = 1 << 11;
const BIT_COMPARATOR: u32 = 1 << 12;

const MASK_UNINIT: u32 = u32::MAX;
static MASK_CACHE: AtomicU32 = AtomicU32::new(MASK_UNINIT);

#[cold]
#[inline(never)]
fn init_mask_cold() -> u32 {
    let mut m = 0u32;
    if trace_events().is_some() { m |= BIT_EVENTS; }
    if trace_line().is_some() { m |= BIT_LINE; }
    if trace_notify().is_some() { m |= BIT_NOTIFY; }
    if trace_power().is_some() { m |= BIT_POWER; }
    if trace_reach().is_some() { m |= BIT_REACH; }
    if trace_retract().is_some() { m |= BIT_RETRACT; }
    if trace_sched().is_some() { m |= BIT_SCHED; }
    if trace_schedule().is_some() { m |= BIT_SCHEDULE; }
    if trace_shove().is_some() { m |= BIT_SHOVE; }
    if trace_side().is_some() { m |= BIT_SIDE; }
    if trace_updates().is_some() { m |= BIT_UPDATES; }
    if trace_write().is_some() { m |= BIT_WRITE; }
    if debug_comparator().is_some() { m |= BIT_COMPARATOR; }
    MASK_CACHE.store(m, Ordering::Relaxed);
    m
}

#[inline(always)]
fn mask() -> u32 {
    let m = MASK_CACHE.load(Ordering::Relaxed);
    if m != MASK_UNINIT {
        return m;
    }
    init_mask_cold()
}

#[inline(always)]
pub(crate) fn tracing() -> bool {
    mask() != 0
}

#[inline(always)]
pub(crate) fn trace_notify_enabled() -> bool {
    mask() & BIT_NOTIFY != 0
}

#[inline(always)]
pub(crate) fn trace_side_enabled() -> bool {
    mask() & BIT_SIDE != 0
}

#[inline(always)]
pub(crate) fn trace_updates_enabled() -> bool {
    mask() & BIT_UPDATES != 0
}

#[inline(always)]
pub(crate) fn trace_write_enabled() -> bool {
    mask() & BIT_WRITE != 0
}

#[inline(always)]
pub(crate) fn trace_sched_enabled() -> bool {
    mask() & BIT_SCHED != 0
}

#[inline(always)]
pub(crate) fn trace_events_enabled() -> bool {
    mask() & BIT_EVENTS != 0
}

#[inline(always)]
pub(crate) fn debug_comparator_enabled() -> bool {
    mask() & BIT_COMPARATOR != 0
}

#[inline(always)]
pub(crate) fn var_os(name: &str) -> Option<&'static OsStr> {
    if mask() == 0 {
        return None;
    }
    match name {
        "MC_TICK_TRACE_EVENTS" => trace_events(),
        "MC_TICK_TRACE_LINE" => trace_line(),
        "MC_TICK_TRACE_NOTIFY" => trace_notify(),
        "MC_TICK_TRACE_POWER" => trace_power(),
        "MC_TICK_TRACE_REACH" => trace_reach(),
        "MC_TICK_TRACE_RETRACT" => trace_retract(),
        "MC_TICK_TRACE_SCHED" => trace_sched(),
        "MC_TICK_TRACE_SCHEDULE" => trace_schedule(),
        "MC_TICK_TRACE_SHOVE" => trace_shove(),
        "MC_TICK_TRACE_SIDE" => trace_side(),
        "MC_TICK_TRACE_UPDATES" => trace_updates(),
        "MC_TICK_TRACE_WRITE" => trace_write(),
        "MC_TICK_DEBUG_COMPARATOR" => debug_comparator(),
        _ => unreachable!("unregistered diagnostic option"),
    }
}

#[inline(always)]
pub(crate) fn var(name: &str) -> Result<&'static str, ()> {
    if mask() == 0 {
        return Err(());
    }
    var_os(name).and_then(OsStr::to_str).ok_or(())
}
