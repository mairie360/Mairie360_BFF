//! MAIR-1406: the staging promotion runs the ZAP and k6 gates one job per module. It lists the modules with
//! `scripts/test-modules.sh zap|k6` and runs `security_test.sh` / `performance_test.sh` with `TEST_MODULES=<module>`.
//! These tests hold the listing to what the scripts would test (`scripts/module-selection.sh`, shared by both) and a
//! one-module run to that module alone, without docker: they run bash, git and node like the promotion's runner.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use regex::Regex;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");
const ALL: [&str; 8] = [
    "user",
    "project",
    "calendar",
    "message",
    "elearning",
    "dashboard",
    "settings",
    "notification",
];
/// Files a throwaway repository needs to list the modules: nothing else of the BFF (no node_modules either).
const SCRIPTS: [&str; 3] = [
    "scripts/test-modules.mjs",
    "scripts/module-selection.sh",
    "scripts/test-modules.sh",
];

/// A directory removed when the test ends, passed or failed.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "mair-1406-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("temp dir");
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(dir: &Path, program: &str, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        .env_remove("TEST_MODULES")
        .env_remove("TEST_BASE_REF");
    for (key, value) in env {
        command.env(key, value);
    }
    command
        .output()
        .unwrap_or_else(|error| panic!("{program} {args:?}: {error}"))
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("utf-8 stdout")
}

fn lines(output: &Output) -> Vec<String> {
    stdout(output).lines().map(str::to_owned).collect()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let mut all = vec![
        "-c",
        "user.name=test",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "commit.gpgsign=false",
    ];
    all.extend_from_slice(args);
    let output = run(dir, "git", &all, &[]);
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    stdout(&output).trim().to_owned()
}

/// A git repository holding only the listing scripts, one commit, no tag and no remote.
fn throwaway_repo(name: &str) -> TempDir {
    let repo = TempDir::new(name);
    for file in SCRIPTS {
        let target = repo.0.join(file);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(Path::new(ROOT).join(file), target).expect(file);
    }
    git(&repo.0, &["init", "--quiet"]);
    git(&repo.0, &["add", "."]);
    git(&repo.0, &["commit", "--quiet", "-m", "base"]);
    repo
}

/// Commits `files` on top of HEAD and returns what `scripts/test-modules.sh <kind>` prints since `base`.
fn modules_after_change(repo: &Path, base: &str, files: &[&str], kind: &str) -> Vec<String> {
    for file in files {
        let path = repo.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("{file}\n")).unwrap();
    }
    git(repo, &["add", "."]);
    git(repo, &["commit", "--quiet", "-m", "change"]);
    let output = run(
        repo,
        "bash",
        &["scripts/test-modules.sh", kind],
        &[("TEST_BASE_REF", base)],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    lines(&output)
}

fn all() -> Vec<String> {
    ALL.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn mair_1406_test_modules_sh_prints_only_module_names_and_every_module_without_a_base() {
    let repo = throwaway_repo("format");
    let tmp = TempDir::new("format-tmpdir");
    let listed = run(&repo.0, "node", &["scripts/test-modules.mjs", "list"], &[]);
    assert!(listed.status.success());
    let name = Regex::new("^[a-z0-9][a-z0-9-]*$").unwrap();
    for kind in ["zap", "k6"] {
        let output = run(
            &repo.0,
            "bash",
            &["scripts/test-modules.sh", kind],
            &[("TMPDIR", tmp.0.to_str().unwrap())],
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let printed = lines(&output);
        assert!(
            printed
                .iter()
                .all(|line| name.is_match(line) && line != "all"),
            "{kind}: {printed:?}"
        );
        // No tag, no remote: every module, in the order of test-modules.mjs, the list the scripts loop over.
        assert_eq!(printed, lines(&listed), "{kind}");
        assert_eq!(printed, all(), "{kind}");
    }
    assert_eq!(
        fs::read_dir(&tmp.0).unwrap().count(),
        0,
        "test-modules.sh left a temporary file"
    );
    assert_eq!(
        git(&repo.0, &["status", "--porcelain"]),
        "",
        "test-modules.sh changed the tree"
    );
}

#[test]
fn mair_1406_test_modules_sh_refuses_an_unknown_test_kind() {
    let output = run(
        Path::new(ROOT),
        "bash",
        &["scripts/test-modules.sh", "newman"],
        &[],
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(stdout(&output).is_empty());
}

#[test]
fn mair_1406_test_modules_sh_lists_only_the_modules_a_change_calls_for() {
    let repo = throwaway_repo("changes");
    let base = git(&repo.0, &["rev-parse", "HEAD"]);
    let calendar = modules_after_change(&repo.0, &base, &["src/routes/calendar/mod.rs"], "zap");
    assert_eq!(calendar, ["calendar"]);
    // Counted since the same base: the calendar change is still in. A project change tests the user module too: it
    // reads Project API in process.
    let project = modules_after_change(&repo.0, &base, &["src/routes/project/mod.rs"], "k6");
    assert_eq!(project, ["user", "project", "calendar"]);

    let docs = throwaway_repo("docs");
    let docs_base = git(&docs.0, &["rev-parse", "HEAD"]);
    assert!(modules_after_change(
        &docs.0,
        &docs_base,
        &["docs/en/technical.md", "tests/app.rs"],
        "zap"
    )
    .is_empty());

    let k6 = throwaway_repo("k6-own");
    let k6_base = git(&k6.0, &["rev-parse", "HEAD"]);
    assert_eq!(
        modules_after_change(&k6.0, &k6_base, &["perf/elearning.js"], "k6"),
        ["elearning"]
    );
    // A k6 file is not a ZAP change.
    assert!(run_kind(&k6.0, &k6_base, "zap").is_empty());

    let shared = throwaway_repo("shared");
    let shared_base = git(&shared.0, &["rev-parse", "HEAD"]);
    assert_eq!(
        modules_after_change(&shared.0, &shared_base, &["src/app.rs"], "zap"),
        all()
    );
}

fn run_kind(repo: &Path, base: &str, kind: &str) -> Vec<String> {
    let output = run(
        repo,
        "bash",
        &["scripts/test-modules.sh", kind],
        &[("TEST_BASE_REF", base)],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    lines(&output)
}

#[test]
fn mair_1406_test_modules_sh_counts_the_changes_since_the_last_release_tag() {
    let repo = throwaway_repo("tag");
    git(&repo.0, &["tag", "v1.0.0"]);
    for file in ["src/routes/settings/mod.rs", "src/routes/dashboard/mod.rs"] {
        let path = repo.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "change\n").unwrap();
    }
    git(&repo.0, &["add", "."]);
    git(&repo.0, &["commit", "--quiet", "-m", "change"]);
    let output = run(&repo.0, "bash", &["scripts/test-modules.sh", "zap"], &[]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(lines(&output), ["dashboard", "settings"]);
}

/// Sources `scripts/select-modules.sh` like the test scripts do and prints MODULES then the files of SPEC_DIR.
#[test]
fn mair_1406_test_modules_sh_compares_a_tagged_commit_with_the_release_before_it() {
    // A promoted commit that carries a release tag itself must not be compared with itself: nothing would be
    // selected and both gates would be skipped without testing anything.
    let repo = throwaway_repo("tagged-head");
    git(&repo.0, &["tag", "v1.0.0"]);
    for file in ["src/routes/settings/mod.rs", "src/routes/dashboard/mod.rs"] {
        let path = repo.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "change\n").unwrap();
    }
    git(&repo.0, &["add", "."]);
    git(&repo.0, &["commit", "--quiet", "-m", "change"]);
    git(&repo.0, &["tag", "v1.1.0"]);
    let output = run(&repo.0, "bash", &["scripts/test-modules.sh", "zap"], &[]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(lines(&output), ["dashboard", "settings"]);
}

fn select(kind: &str, modules: &str, tmp: &TempDir) -> Output {
    let script = r#"source ./scripts/select-modules.sh >/dev/null
printf 'MODULES=%s\n' "$MODULES"
for module in $MODULES; do node -e 'const s = require(process.argv[1]); console.log(Object.keys(s.paths).join(" "))' "$SPEC_DIR/$module.json"; done
rm -rf "$SPEC_DIR""#;
    run(
        Path::new(ROOT),
        "bash",
        &["-c", script],
        &[
            ("TEST_KIND", kind),
            ("TEST_MODULES", modules),
            ("TMPDIR", tmp.0.to_str().unwrap()),
        ],
    )
}

#[test]
fn mair_1406_test_modules_with_one_module_runs_that_module_alone_on_its_own_contract_cut() {
    let tmp = TempDir::new("one-module");
    for kind in ["zap", "k6"] {
        let output = select(kind, "calendar", &tmp);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let printed = lines(&output);
        assert_eq!(printed[0], "MODULES=calendar", "{kind}");
        assert_eq!(printed.len(), 2, "{printed:?}");
        let paths: Vec<&str> = printed[1].split(' ').collect();
        assert!(
            !paths.is_empty() && paths.iter().all(|path| path.starts_with("/calendar")),
            "{paths:?}"
        );
    }
    assert_eq!(
        fs::read_dir(&tmp.0).unwrap().count(),
        0,
        "the contract cut was not removed"
    );
}

#[test]
fn mair_1406_test_modules_takes_comma_or_space_lists_and_all() {
    let tmp = TempDir::new("lists");
    let first = |output: Output| lines(&output).first().cloned().unwrap_or_default();
    assert_eq!(
        first(select("zap", "user,settings", &tmp)),
        "MODULES=user settings"
    );
    assert_eq!(
        first(select("k6", "user settings", &tmp)),
        "MODULES=user settings"
    );
    assert_eq!(
        first(select("zap", " message , dashboard ", &tmp)),
        "MODULES=message dashboard"
    );
    assert_eq!(
        first(select("zap", "all", &tmp)),
        format!("MODULES={}", ALL.join(" "))
    );
}

#[test]
fn mair_1406_test_modules_refuses_an_unknown_module_by_name() {
    let tmp = TempDir::new("unknown");
    let output = select("zap", "calendar,agenda", &tmp);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Unknown module 'agenda'"), "{stderr}");
    assert_eq!(
        fs::read_dir(&tmp.0).unwrap().count(),
        0,
        "a refused run left a contract cut"
    );
}

#[test]
fn mair_1406_the_scripts_and_the_listing_read_the_same_selection() {
    let read = |file: &str| fs::read_to_string(Path::new(ROOT).join(file)).expect(file);
    for (script, kind, spec) in [
        (
            "security_test.sh",
            "zap",
            "ZAP_SPEC_FILE=\"$SPEC_DIR/$module.json\"",
        ),
        (
            "performance_test.sh",
            "k6",
            "K6_SPEC_FILE=\"$SPEC_DIR/$module.json\"",
        ),
    ] {
        let text = read(script);
        assert!(
            text.contains(&format!(
                "TEST_KIND={kind} source ./scripts/select-modules.sh"
            )),
            "{script}"
        );
        assert!(text.contains("for module in $MODULES; do"), "{script}");
        assert!(
            text.contains(spec),
            "{script}: each pass reads its own module's contract cut"
        );
        assert!(
            text.contains("Module $module: exit code"),
            "{script}: a failed pass names its module"
        );
    }
    assert!(read("scripts/select-modules.sh").contains("source ./scripts/module-selection.sh"));
    assert!(read("scripts/test-modules.sh").contains("source ./scripts/module-selection.sh"));
}

#[test]
fn mair_1406_test_modules_refuses_a_list_with_an_unmatched_quote() {
    // `xargs` prints `calendar` before it rejects the quote: the run must not go on with half of the list.
    let tmp = TempDir::new("quote");
    let output = select("zap", "calendar,agenda'", &tmp);
    assert!(!output.status.success(), "{}", stdout(&output));
    assert!(
        !stdout(&output).contains("MODULES=calendar"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn mair_1406_test_modules_sh_fails_when_the_module_listing_fails() {
    // A listing that cannot run must fail the matrix job, not print an empty list that skips the gates.
    let repo = throwaway_repo("listing-fails");
    let tmp = TempDir::new("listing-fails-tmpdir");
    fs::write(
        repo.0.join("scripts/test-modules.mjs"),
        "process.exit(3);\n",
    )
    .unwrap();
    for kind in ["zap", "k6"] {
        let output = run(
            &repo.0,
            "bash",
            &["scripts/test-modules.sh", kind],
            &[("TMPDIR", tmp.0.to_str().unwrap())],
        );
        assert!(!output.status.success(), "{kind}: {}", stdout(&output));
        assert_eq!(stdout(&output).trim(), "", "{kind}");
    }
}
