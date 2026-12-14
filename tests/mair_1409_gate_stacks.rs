//! The stacks of the integration, ZAP and k6 gates sign in and set second factors as a few users, many times over: the
//! limiters of the authentication API and of Core, switched by `RATE_LIMIT_ENABLED` alone, answered `429` to their
//! fixtures.

/// The lines of one service of a compose file.
fn service(file: &str, name: &str) -> String {
    let compose = std::fs::read_to_string(file).unwrap();
    let header = format!("\n  {name}:\n");
    let (_, rest) = compose
        .split_once(&header)
        .unwrap_or_else(|| panic!("{file} has no {name} service"));
    rest.lines()
        .take_while(|line| line.is_empty() || line.starts_with("    ") || line.starts_with("  #"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn mair_1409_the_gate_stacks_switch_off_the_upstream_rate_limits() {
    for file in [
        "docker-compose-integration.yml",
        "docker-compose-security.yml",
        "docker-compose-performance.yml",
    ] {
        for name in ["auth", "mairie360-api"] {
            assert!(
                service(file, name).contains("RATE_LIMIT_ENABLED: \"false\""),
                "{file}: the {name} service keeps its rate limit"
            );
        }
    }
}
