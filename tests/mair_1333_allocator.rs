//! MAIR-1333: the binary runs on mimalloc, not on musl's default allocator (the image is Alpine/musl).

const MAIN: &str = include_str!("../src/main.rs");
const MANIFEST: &str = include_str!("../Cargo.toml");

#[test]
fn mair_1333_the_binary_declares_mimalloc_as_its_global_allocator() {
    let declaration = MAIN
        .split("#[global_allocator]")
        .nth(1)
        .expect("src/main.rs declares a #[global_allocator]");
    assert!(
        declaration
            .trim_start()
            .starts_with("static GLOBAL: MiMalloc = MiMalloc;"),
        "{declaration}"
    );
    assert_eq!(MAIN.matches("#[global_allocator]").count(), 1);
}

#[test]
fn mair_1333_mimalloc_is_a_runtime_dependency() {
    let dependencies = MANIFEST
        .split("[dependencies]")
        .nth(1)
        .and_then(|rest| rest.split("\n[").next())
        .expect("[dependencies] section");
    assert!(
        dependencies
            .lines()
            .any(|line| line.starts_with("mimalloc = ")),
        "{dependencies}"
    );
}

#[test]
fn mair_1333_the_image_stays_on_alpine_musl() {
    let dockerfile = include_str!("../Dockerfile");
    // Any Rust version, as long as the builder is the Alpine (musl) image: Renovate moves the version.
    let builder = dockerfile
        .lines()
        .find(|line| line.starts_with("FROM rust:"))
        .expect("a rust builder stage");
    let tag = builder
        .trim_start_matches("FROM rust:")
        .split(['@', ' '])
        .next()
        .unwrap_or_default();
    assert!(tag.contains("-alpine"), "{builder}");
    assert!(dockerfile.contains("\nFROM alpine:"), "{dockerfile}");
}
