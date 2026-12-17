//! Feature flags of the BFF (MAIR-1462): a feature that is not enabled on the instance can neither be called nor
//! show in the answers.
//!
//! The flags are `FEATURE_FLAGS` (comma-separated feature names, or `*` for every feature; unset or empty disables
//! every feature), read once at startup by [`crate::startup::feature_flags`] and registered as
//! `web::Data<FeatureFlags>` by [`crate::app::app_with`]. See `mairie360_bffs_lib::features` for the format.
//!
//! - The routes of a feature are wrapped in [`RequireFeature`], last (so it runs before `require_session`): while
//!   the flag is off they answer the JSON 404 of an unknown route.
//! - The fields a feature adds to an answer are dropped with `FeatureFlags::strip_fields` (a handler takes
//!   `flags: FeatureFlags` as an argument); they must be optional in `contracts/openapi.json`.
//! - Every flag is declared in [`FEATURES`] with the operations of the contract it gates, and in Deploiment's
//!   `features.yaml`, which enables it per instance.

pub use mairie360_bffs_lib::features::{FeatureFlags, RequireFeature};

/// A feature the BFF checks.
#[derive(Debug, Clone, Copy)]
pub struct Feature {
    /// Its flag, as declared in Deploiment's `features.yaml`.
    pub flag: &'static str,
    /// The operations of `contracts/openapi.json` (`METHOD /path`, the contract's path template) that answer the JSON
    /// 404 while the flag is off. Operations that only lose fields are not listed.
    pub operations: &'static [&'static str],
}

/// Every feature the BFF checks. Empty until the first feature of the epic MAIR-1457 is gated.
pub const FEATURES: &[Feature] = &[];

/// The feature gating the operation `method path` (`GET /projects/{projectId}`), if any.
#[must_use]
pub fn feature_of(method: &str, path: &str) -> Option<&'static Feature> {
    let operation = format!("{} {path}", method.to_ascii_uppercase());
    FEATURES
        .iter()
        .find(|feature| feature.operations.contains(&operation.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mairie360_bffs_lib::features::is_valid_flag_name;

    #[test]
    fn every_declared_flag_is_a_valid_feature_name() {
        for feature in FEATURES {
            assert!(
                is_valid_flag_name(feature.flag),
                "invalid flag {}",
                feature.flag
            );
        }
        let mut flags: Vec<_> = FEATURES.iter().map(|feature| feature.flag).collect();
        flags.sort_unstable();
        flags.dedup();
        assert_eq!(flags.len(), FEATURES.len(), "a flag is declared twice");
    }

    #[test]
    fn ungated_operations_have_no_feature() {
        assert!(feature_of("get", "/health").is_none());
    }
}
