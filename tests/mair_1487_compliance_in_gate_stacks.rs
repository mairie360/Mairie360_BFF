//! The merged API refuses to start without the compliance service (`COMPLIANCE_API_URL` / `COMPLIANCE_API_TOKEN`): the
//! stacks that did not provide it waited for its `/ready` forever and the gates never finished.

const STACKS: [&str; 5] = [
    "docker-compose-integration.yml",
    "docker-compose-security.yml",
    "docker-compose-performance.yml",
    "docker-compose-gdpr-marker.yml",
    "docker-compose-gdpr-simulation.yml",
];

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
fn mair_1487_the_gate_stacks_give_the_merged_api_its_compliance_service() {
    for file in STACKS {
        let api = service(file, "mairie360-api");
        for expected in [
            "compliance-ready:",
            "COMPLIANCE_API_URL: http://compliance:3004",
            "COMPLIANCE_API_TOKEN: ${COMPLIANCE_API_TOKEN:?",
        ] {
            assert!(
                api.contains(expected),
                "{file}: mairie360-api lacks {expected}"
            );
        }
        assert!(
            service(file, "compliance").contains("COMPLIANCE_API_TOKEN: ${COMPLIANCE_API_TOKEN:?")
        );
        assert!(service(file, "liquibase").contains("-Dcompliance_api_password="));
    }
    let secrets = std::fs::read_to_string("stack_secrets.sh").unwrap();
    assert!(secrets.contains("export COMPLIANCE_API_TOKEN"));
}

/// A service that never gets ready must fail the gate, not hang it.
#[test]
fn mair_1487_the_readiness_sidecars_give_up() {
    for file in STACKS {
        for name in ["auth-ready", "compliance-ready", "mairie360-api-ready"] {
            assert!(
                service(file, name).contains("-lt 90 ] ||"),
                "{file}: {name} waits forever"
            );
        }
    }
}
