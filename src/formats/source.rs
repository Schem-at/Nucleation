//! Source coordinates and save rules that the standard file headers omit.
//! The origin describes the file's own coordinate zero. Litematica keeps
//! region positions, while Sponge and Java structures rebase to a corner.

use super::error::Result;
use crate::metadata::Metadata;
use quartz_nbt::{NbtCompound, NbtList, NbtTag};

const KEY: &str = "NucleationSource";

pub(super) fn write(
    metadata: &Metadata,
    target: &mut NbtCompound,
    file_zero: (i32, i32, i32),
) -> Result<()> {
    let mut source = NbtCompound::new();
    if metadata.world_position((0, 0, 0)).is_some() {
        let (x, y, z) = metadata
            .world_position(file_zero)
            .ok_or("source origin overflow")?;
        source.insert("Origin", NbtTag::IntArray(vec![x, y, z]));
    }
    if let Some(time) = metadata.source_fixed_day_time {
        source.insert("FixedDayTime", NbtTag::Long(time));
    }
    if !metadata.source_enabled_features.is_empty() {
        let flags: Vec<_> = metadata
            .source_enabled_features
            .iter()
            .cloned()
            .map(NbtTag::String)
            .collect();
        source.insert("EnabledFeatures", NbtTag::List(NbtList::from(flags)));
    }
    // The native header already carries the version in the usual case.
    if let (Some(save), Some(file)) = (metadata.source_data_version, metadata.mc_version) {
        if save != file {
            source.insert("DataVersion", NbtTag::Int(save));
        }
    }
    if !source.is_empty() {
        target.insert(KEY, NbtTag::Compound(source));
    }
    Ok(())
}

pub(super) fn read(metadata: &mut Metadata, parent: &NbtCompound) -> Result<()> {
    if !parent.contains_key(KEY) {
        return Ok(());
    }
    let source = parent.get::<_, &NbtCompound>(KEY)?;
    if source.contains_key("Origin") {
        metadata.source_origin = Some(
            source
                .get::<_, &[i32]>("Origin")?
                .try_into()
                .map_err(|_| "NucleationSource.Origin needs three coordinates")?,
        );
    }
    if source.contains_key("FixedDayTime") {
        metadata.source_fixed_day_time = Some(source.get::<_, i64>("FixedDayTime")?);
    }
    if source.contains_key("EnabledFeatures") {
        for flag in source.get::<_, &NbtList>("EnabledFeatures")?.iter() {
            let NbtTag::String(name) = flag else {
                return Err("NucleationSource.EnabledFeatures must be a list of strings".into());
            };
            metadata.source_enabled_features.push(name.clone());
        }
    }
    if source.contains_key("DataVersion") {
        metadata.source_data_version = Some(source.get::<_, i32>("DataVersion")?);
    }
    Ok(())
}
