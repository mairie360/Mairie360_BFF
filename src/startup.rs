//! Fail-fast startup check: the BFF refuses to start without an address for each upstream or without Core's session
//! public key, naming what is missing, instead of failing on the first request.

use mairie360_bffs_lib::config::assert_configured;
use mairie360_bffs_lib::features::FeatureFlags;
use mairie360_bffs_lib::session::session_keys_from_env;

/// Every upstream this BFF cannot work without, configured by `<SERVICE>_URL` (+ optional `<SERVICE>_PORT`).
pub const UPSTREAM_SERVICES: [&str; 6] = [
    "PROJECT_API",
    "CALENDAR_API",
    "MESSAGE_API",
    "ELEARNING_API",
    "CORE_API",
    // The renewal and the end of a session (`/auth/refresh`, `/auth/logout`).
    "AUTH_API",
];

/// Default listening port.
pub const DEFAULT_PORT: u16 = 4000;

/// # Errors
/// The message naming the missing or invalid variable (never its value).
pub fn assert_startup_configuration() -> Result<(), String> {
    assert_configured(&UPSTREAM_SERVICES)?;
    match session_keys_from_env() {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err("Missing configuration: JWT_PUBLIC_KEY".to_owned()),
        Err(_) => Err(
            "Invalid configuration: JWT_PUBLIC_KEY must hold Ed25519 PUBLIC KEY PEM blocks"
                .to_owned(),
        ),
    }
}

/// `PORT`, or [`DEFAULT_PORT`] when unset or not a port.
#[must_use]
pub fn listen_port() -> u16 {
    std::env::var("PORT")
        .ok()
        .and_then(|port| port.trim().parse().ok())
        .unwrap_or(DEFAULT_PORT)
}

/// The feature flags of the instance (`FEATURE_FLAGS`), read once at startup and logged (MAIR-1462). Unset or empty:
/// every feature is disabled.
#[must_use]
pub fn feature_flags() -> FeatureFlags {
    let flags = FeatureFlags::from_env();
    let enabled = flags.to_string();
    tracing::info!(
        feature_flags = if enabled.is_empty() {
            "none"
        } else {
            enabled.as_str()
        },
        "feature flags"
    );
    flags
}
