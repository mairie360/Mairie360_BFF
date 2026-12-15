//! The runtime stage of the production image upgrades its packages: the base image is pinned by digest and
//! can lag behind the security fixes the release gate (Trivy) refuses to ship without.

use std::fs;

fn runtime_stage() -> String {
    let dockerfile =
        fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Dockerfile")).expect("Dockerfile");
    let lines: Vec<&str> = dockerfile.lines().collect();
    let start = lines
        .iter()
        .rposition(|line| line.starts_with("FROM "))
        .expect("a runtime stage");
    lines[start..].join("\n")
}

#[test]
fn mair_1375_the_runtime_stage_upgrades_its_packages_before_installing_more() {
    let stage = runtime_stage();
    let upgrade = stage
        .find("apk upgrade --no-cache")
        .expect("the runtime stage must upgrade the packages of the pinned base image");
    let install = stage
        .find("apk add")
        .expect("the runtime stage installs curl");
    assert!(upgrade < install, "upgrade first, then install: {stage}");
}

#[test]
fn mair_1375_the_runtime_stage_still_runs_as_a_non_root_user() {
    let stage = runtime_stage();
    assert!(stage.contains("USER 10001:10001"), "{stage}");
}
