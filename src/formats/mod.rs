/// Version of the root-level `NucleationTest {Format, Spec}` compound that
/// carries a build's embedded test. Written identically by every format whose
/// writer preserves the tag (`litematic`, `schematic`).
pub(crate) const NUCLEATION_TEST_FORMAT: i32 = 1;

pub mod anvil;
pub mod classic_schematic;
pub mod error;
pub mod gametest;
pub mod limits;
pub mod litematic;
pub mod manager;
pub mod mcstructure;
mod nbt_stream;
pub mod schematic;
pub mod snapshot;
mod source;
pub mod structure_nbt;
pub mod structure_snbt;
pub mod world;
#[cfg(not(target_arch = "wasm32"))]
pub mod world_pack;
pub mod world_stream;

pub(crate) type GzWriter = std::io::BufWriter<flate2::write::GzEncoder<Vec<u8>>>;

/// Write a canonicalized `root` as uncompressed NBT through a gzip encoder;
/// `fill_list` streams the lists it claims (see [`nbt_stream::write_root`]).
///
/// The NBT writer issues one small write per tag; buffering them in front of
/// the encoder hands deflate large blocks instead of per-tag calls.
pub(crate) fn gzip_nbt<F>(
    root: &quartz_nbt::NbtCompound,
    compression: flate2::Compression,
    fill_list: F,
) -> error::Result<Vec<u8>>
where
    F: FnMut(&[&str], &mut GzWriter) -> std::io::Result<bool>,
{
    let encoder = flate2::write::GzEncoder::new(Vec::new(), compression);
    let mut writer = std::io::BufWriter::with_capacity(1 << 16, encoder);
    nbt_stream::write_root(&mut writer, root, fill_list)?;
    // `into_inner` writes out the buffer without flushing the encoder (a
    // gzip flush would emit an extra sync block into the stream).
    let encoder = writer
        .into_inner()
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    Ok(encoder.finish()?)
}
