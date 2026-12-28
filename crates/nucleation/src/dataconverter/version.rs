//! Encoded version arithmetic, ported from
//! `DataConverterJava/.../converters/DataConverter.java:39-53`.
//!
//! A "version" in the engine is a single 64-bit value packing the integer data
//! version in the high 32 bits and a sub-step in the low 32 bits, so that
//! `encode(v, step) < encode(v, step+1) < encode(v+1, 0)` — a total order over
//! (version, step). The walk in [`crate::dataconverter::engine`] iterates this
//! order ascending (forward) or descending (reverse).

/// An encoded (version, step) pair. High 32 bits = data version, low 32 = step.
pub type EncodedVersion = u64;

/// `encodeVersions(version, step)` — DataConverter.java:39-41.
#[inline]
pub const fn encode_versions(version: i32, step: i32) -> EncodedVersion {
    ((version as i64 as u64) << 32) | ((step as u32) as u64)
}

/// Decode the data version (high 32 bits) — DataConverter.java:43-45.
#[inline]
pub const fn get_version(encoded: EncodedVersion) -> i32 {
    (encoded >> 32) as i32
}

/// Decode the sub-step (low 32 bits) — DataConverter.java:47-49.
#[inline]
pub const fn get_step(encoded: EncodedVersion) -> i32 {
    encoded as u32 as i32
}

/// Human-readable `version.step` — DataConverter.java:51-53.
pub fn encoded_to_string(encoded: EncodedVersion) -> String {
    format!("{}.{}", get_version(encoded), get_step(encoded))
}

/// The step value used for the endpoints of a top-level conversion request:
/// `Integer.MAX_VALUE`, so the source endpoint sits past every sub-step of its
/// version and the target endpoint includes every sub-step of the target
/// (MCDataConverter.java:43-49).
pub const MAX_STEP: i32 = i32::MAX;

/// `V99.VERSION` — the legacy/pre-converter sentinel. Data with no `DataVersion`
/// tag (1.7.10 and earlier) is clamped up to this before conversion
/// (MCDataConverter.java:46).
pub const V99: i32 = 99;

/// Latest supported Minecraft Java Edition release string.
pub const LATEST_MC_VERSION: &str = "26.4.1";

/// Protocol version for [`LATEST_MC_VERSION`] (MC 26.4.1).
pub const LATEST_PROTOCOL_VERSION: u32 = 779;

/// Known Minecraft Java Edition release strings paired with their world `DataVersion`,
/// ordered newest-first.
pub const KNOWN_MC_VERSIONS: &[(&str, i32)] = &[
    ("26.4.1", 5141),
    ("26.4", 5140),
    ("26.3", 5023),
    ("26.2", 4903),
    ("26.1.2", 4792),
    ("26.1.1", 4791),
    ("26.1", 4790),
    ("1.21.11", 4671),
    ("1.21.10", 4556),
    ("1.21.9", 4554),
    ("1.21.8", 4440),
    ("1.21.7", 4438),
    ("1.21.6", 4435),
    ("1.21.5", 4325),
    ("1.21.4", 4189),
    ("1.21.3", 4082),
    ("1.21.1", 3955),
    ("1.21", 3953),
    ("1.20.6", 3839),
    ("1.20.4", 3700),
    ("1.20.1", 3465),
    ("1.19.4", 3337),
    ("1.19.2", 3120),
    ("1.18.2", 2975),
    ("1.17.1", 2730),
    ("1.16.5", 2586),
    ("1.15.2", 2230),
    ("1.14.4", 1976),
    ("1.13.2", 1631),
    ("1.12.2", 1343),
];

/// Resolve a user-supplied Minecraft version spec (`"latest"`, a release string
/// like `"26.4.1"` / `"26.2"` / `"1.21.11"`, or a non-negative integer data
/// version like `"5141"` / `"4903"`) to its world `DataVersion`.
pub fn resolve_mc_version(spec: &str) -> Option<i32> {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("latest") {
        return Some(super::CANONICAL_DATA_VERSION);
    }
    if let Ok(dv) = trimmed.parse::<i32>() {
        return (dv >= 0).then_some(dv);
    }
    KNOWN_MC_VERSIONS
        .iter()
        .find(|&&(ver, _)| ver.eq_ignore_ascii_case(trimmed))
        .map(|&(_, dv)| dv)
}

/// Look up the Minecraft release string for an exact known `DataVersion`.
pub fn mc_version_for_data_version(data_version: i32) -> Option<&'static str> {
    KNOWN_MC_VERSIONS
        .iter()
        .find(|&&(_, dv)| dv == data_version)
        .map(|&(ver, _)| ver)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_mc_version_handles_latest_releases_and_integers() {
        assert_eq!(resolve_mc_version("latest"), Some(5141));
        assert_eq!(resolve_mc_version("LATEST"), Some(5141));
        assert_eq!(resolve_mc_version(""), Some(5141));
        assert_eq!(resolve_mc_version("26.4.1"), Some(5141));
        assert_eq!(resolve_mc_version("26.4"), Some(5140));
        assert_eq!(resolve_mc_version("26.3"), Some(5023));
        assert_eq!(resolve_mc_version("26.2"), Some(4903));
        assert_eq!(resolve_mc_version("1.21.11"), Some(4671));
        assert_eq!(resolve_mc_version("4903"), Some(4903));
        assert_eq!(resolve_mc_version("-1"), None);
        assert_eq!(resolve_mc_version("not-a-version"), None);
    }

    #[test]
    fn mc_version_for_data_version_round_trips_latest() {
        assert_eq!(
            mc_version_for_data_version(super::super::CANONICAL_DATA_VERSION),
            Some(LATEST_MC_VERSION)
        );
        assert_eq!(mc_version_for_data_version(4903), Some("26.2"));
        assert_eq!(mc_version_for_data_version(4671), Some("1.21.11"));
        assert_eq!(mc_version_for_data_version(999_999), None);
    }
}
