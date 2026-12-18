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

pub use mairie360_bffs_lib::features::{is_valid_flag_name, FeatureFlags, RequireFeature};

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
    find_feature(FEATURES, method, path)
}

fn find_feature<'a>(features: &'a [Feature], method: &str, path: &str) -> Option<&'a Feature> {
    let operation = format!("{} {path}", method.to_ascii_uppercase());
    features
        .iter()
        .find(|feature| feature.operations.contains(&operation.as_str()))
}

/// The problems of a list of declarations: a flag that is not a valid feature name, a flag declared twice.
#[must_use]
pub fn declaration_errors(features: &[Feature]) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut errors = Vec::new();
    for feature in features {
        if !is_valid_flag_name(feature.flag) {
            errors.push(format!("invalid flag {}", feature.flag));
        }
        if !seen.insert(feature.flag) {
            errors.push(format!("flag {} declared twice", feature.flag));
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &[Feature] = &[
        Feature {
            flag: "message-reactions",
            operations: &["POST /conversations/{conversationId}/reactions"],
        },
        Feature {
            flag: "project-budget",
            operations: &[],
        },
    ];

    #[test]
    fn every_declared_flag_is_a_valid_feature_name() {
        assert_eq!(declaration_errors(FEATURES), Vec::<String>::new());
        assert_eq!(declaration_errors(SAMPLE), Vec::<String>::new());
    }

    #[test]
    fn refuses_invalid_and_duplicate_flags() {
        let features = [
            Feature {
                flag: "mair-1462",
                operations: &[],
            },
            Feature {
                flag: "chat",
                operations: &[],
            },
            Feature {
                flag: "chat",
                operations: &[],
            },
        ];
        assert_eq!(
            declaration_errors(&features),
            vec![
                "invalid flag mair-1462".to_owned(),
                "flag chat declared twice".to_owned()
            ]
        );
    }

    #[test]
    fn finds_the_feature_of_an_operation() {
        let found = find_feature(SAMPLE, "post", "/conversations/{conversationId}/reactions");
        assert_eq!(found.map(|feature| feature.flag), Some("message-reactions"));
        assert!(find_feature(SAMPLE, "get", "/conversations/{conversationId}/reactions").is_none());
        assert!(feature_of("get", "/health").is_none());
    }
}
