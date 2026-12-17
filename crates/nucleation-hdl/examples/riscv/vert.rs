//! Thin wrapper around [`nucleation_hdl::routing::vertical`] for the 32-bit RV32IM CPU.
#![allow(dead_code)]

use nucleation_hdl::{
    hardware::Point,
    routing::vertical as rv,
    HdlError, Tile,
};

#[allow(unused_imports)]
pub use rv::{
    Dir, RiserStyle, TowerEndpoints, GLASS_TOWER_FOOTPRINT, GLASS_TOWER_MIN_PITCH_X,
    GLASS_TOWER_MIN_PITCH_Z, GLOW_RISER_FOOTPRINT, GLOW_RISER_MIN_PITCH, SPIRAL_DROP_FOOTPRINT,
    SPIRAL_DROP_MIN_PITCH_X, SPIRAL_DROP_MIN_PITCH_Z,
};

/// Build a compact **3×2** glass+dust upward spiral tower via [`nucleation_hdl::routing::glass_tower_up`].
#[allow(clippy::too_many_arguments)]
pub fn glass_tower_up(
    tile: &mut Tile,
    label: &str,
    x: i32,
    z: i32,
    y_lo: i32,
    y_hi: i32,
    entry_from: Dir,
    exit_to: Dir,
) -> Result<(Point, Point), HdlError> {
    let ep = rv::glass_tower_up(tile, label, x, z, y_lo, y_hi, entry_from, exit_to)?;
    Ok((ep.entry, ep.exit))
}

/// Build an ultra-compact **2×1** alternating glowstone/glass upward riser via [`nucleation_hdl::routing::glow_riser_up`].
#[allow(clippy::too_many_arguments)]
pub fn glow_riser_up(
    tile: &mut Tile,
    label: &str,
    x: i32,
    z: i32,
    y_lo: i32,
    y_hi: i32,
    entry_from: Dir,
    exit_to: Dir,
) -> Result<(Point, Point), HdlError> {
    let ep = rv::glow_riser_up(tile, label, x, z, y_lo, y_hi, entry_from, exit_to)?;
    Ok((ep.entry, ep.exit))
}

/// Build a compact **3×3** hollow-center solid-block downward spiral via [`nucleation_hdl::routing::spiral_drop_down`].
#[allow(clippy::too_many_arguments)]
pub fn spiral_drop_down(
    tile: &mut Tile,
    label: &str,
    x: i32,
    z: i32,
    y_hi: i32,
    y_lo: i32,
    entry_from: Dir,
    exit_to: Dir,
) -> Result<(Point, Point), HdlError> {
    let ep = rv::spiral_drop_down(tile, label, x, z, y_hi, y_lo, entry_from, exit_to)?;
    Ok((ep.entry, ep.exit))
}

#[allow(clippy::too_many_arguments)]
pub fn glass_tower_array_up(
    tile: &mut Tile,
    prefix: &str,
    count: usize,
    x0: i32,
    z0: i32,
    y_lo: i32,
    y_hi: i32,
    entry_from: Dir,
    exit_to: Dir,
) -> Result<Vec<(Point, Point)>, HdlError> {
    Ok(
        rv::glass_tower_array_up(tile, prefix, count, x0, z0, y_lo, y_hi, entry_from, exit_to)?
            .into_iter()
            .map(|e| (e.entry, e.exit))
            .collect(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn spiral_drop_array_down(
    tile: &mut Tile,
    prefix: &str,
    count: usize,
    x0: i32,
    z0: i32,
    y_hi: i32,
    y_lo: i32,
    entry_from: Dir,
    exit_to: Dir,
) -> Result<Vec<(Point, Point)>, HdlError> {
    Ok(
        rv::spiral_drop_array_down(tile, prefix, count, x0, z0, y_hi, y_lo, entry_from, exit_to)?
            .into_iter()
            .map(|e| (e.entry, e.exit))
            .collect(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn horizontal_to_vertical_bus(
    tile: &mut Tile,
    prefix: &str,
    count: usize,
    x0: i32,
    z0: i32,
    y_lo: i32,
    y_base: i32,
    entry_from: Dir,
    exit_to: Dir,
) -> Result<Vec<(Point, Point)>, HdlError> {
    Ok(rv::horizontal_to_vertical_bus(
        tile,
        prefix,
        count,
        x0,
        z0,
        y_lo,
        y_base,
        entry_from,
        exit_to,
        RiserStyle::GlassTower,
    )?
    .into_iter()
    .map(|e| (e.entry, e.exit))
    .collect())
}
