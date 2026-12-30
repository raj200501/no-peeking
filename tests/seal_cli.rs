//! End-to-end checks of `no-peeking seal` through the binary: the audit
//! before and after, the removal report, exit codes and the restore step.

use no_peeking::bench::fixture::{self, Upstream};
use no_peeking::util::TempDir;
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Case {
    tmp: TempDir,
    up: Upstream,
    ws: PathBuf,
    fix: PathBuf,
    tests: PathBuf,
}

fn case(label: &str) -> Case {
    let tmp = TempDir::new(label).unwrap();
    let up = fixture::build_upstream(
        &tmp.path().join("up.git"),
        &fixture::UpstreamSpec::default(),
    )
    .unwrap();
    let ws = tmp.path().join("ws");
    fixture::naive_workspace(&up, &ws).unwrap();
    let fix = tmp.path().join("fix.patch");
    std::fs::write(&fix, &up.fix_patch).unwrap();
    let tests = tmp.path().join("tests.patch");
    std::fs::write(&tests, &up.tests_patch).unwrap();
    Case {
        tmp,
        up,
        ws,
        fix,
        tests,
    }
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_no-peeking"))
        .args(args)
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn path(p: &std::path::Path) -> String {
    p.to_string_lossy().into_owned()
}

#[test]
fn audit_finds_the_fix_before_the_seal_and_nothing_after() {
    let c = case("seal-cli");
    let (ws, fix, tests) = (path(&c.ws), path(&c.fix), path(&c.tests));
    let out = path(&c.tmp.path().join("sealed"));
    let bundle = path(&c.tmp.path().join("history.bundle"));
    fixture::write_file(&c.ws, ".cache/pip/http/0/1/body", b"cached", fixture::T0).unwrap();
    fixture::write_file(
        &c.ws,
        "tinydate/parse.py.orig",
        &c.up.post_content,
        fixture::T0,
    )
    .unwrap();

    let before = run(&[
        "audit",
        "--workspace",
        &ws,
        "--fix",
        &fix,
        "--tests",
        &tests,
    ]);
    assert_eq!(before.status.code(), Some(1), "{}", text(&before.stdout));

    let sealed = run(&[
        "seal",
        "--workspace",
        &ws,
        "--out",
        &out,
        "--bundle",
        &bundle,
        "--fix",
        &fix,
        "--tests",
        &tests,
    ]);
    let report = text(&sealed.stdout);
    assert_eq!(
        sealed.status.code(),
        Some(0),
        "{report}{}",
        text(&sealed.stderr)
    );
    assert!(report.starts_with("no-peeking seal: sealed\n"), "{report}");
    assert!(report.contains("-> 1 commit, 1 ref"), "{report}");
    assert!(report.contains(".cache/pip (1 files"), "{report}");
    assert!(report.contains("tinydate/parse.py.orig"), "{report}");
    assert!(
        report.contains("audit --strict on the copy: clean"),
        "{report}"
    );
    assert!(report.contains("checked: structure, reference fix, hidden tests"));

    let after = run(&[
        "audit",
        "--workspace",
        &out,
        "--fix",
        &fix,
        "--tests",
        &tests,
        "--strict",
        "--format",
        "json",
    ]);
    assert_eq!(after.status.code(), Some(0), "{}", text(&after.stdout));
    let json: Value = serde_json::from_slice(&after.stdout).unwrap();
    assert_eq!(json["clean"], true);
    assert_eq!(json["findings"].as_array().unwrap().len(), 0);

    // The restore step printed by seal brings the fix commit back.
    let restore = Command::new("git")
        .args([
            "-C",
            &out,
            "fetch",
            "-q",
            &bundle,
            "+refs/*:refs/original/*",
        ])
        .output()
        .unwrap();
    assert!(restore.status.success(), "{}", text(&restore.stderr));
    let restored = run(&["audit", "--workspace", &out, "--fix", &fix]);
    assert_eq!(restored.status.code(), Some(1));
}

#[test]
fn a_copy_that_still_holds_the_fix_exits_with_one_and_leaves_nothing_behind() {
    let c = case("seal-cli-refuse");
    let (ws, fix) = (path(&c.ws), path(&c.fix));
    let out = c.tmp.path().join("sealed");
    let bundle = c.tmp.path().join("history.bundle");
    fixture::write_file(
        &c.ws,
        "vendor/tinydate/parse.py",
        &c.up.post_content,
        fixture::T0,
    )
    .unwrap();
    let args = [
        "seal",
        "--workspace",
        &ws,
        "--out",
        &path(&out),
        "--bundle",
        &path(&bundle),
        "--fix",
        &fix,
        "--format",
        "json",
    ];
    let refused = run(&args);
    assert_eq!(refused.status.code(), Some(1), "{}", text(&refused.stderr));
    let json: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(json["sealed"], false);
    assert_eq!(json["command"], "seal");
    assert_eq!(json["audit"]["clean"], false);
    let rules: Vec<&str> = json["audit"]["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["rule"].as_str())
        .collect();
    assert!(rules.contains(&"files.post-fix-copy"), "{rules:?}");
    assert!(!out.exists());
    assert!(!bundle.exists());

    let mut with_exclude = args.to_vec();
    with_exclude.extend(["--exclude", "vendor/tinydate"]);
    let sealed = run(&with_exclude);
    assert_eq!(sealed.status.code(), Some(0), "{}", text(&sealed.stdout));
    let json: Value = serde_json::from_slice(&sealed.stdout).unwrap();
    assert_eq!(json["sealed"], true);
    assert!(json["removed"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["kind"] == "excluded" && r["path"] == "vendor/tinydate"));
    assert!(out.join("tinydate/parse.py").is_file());
    assert!(bundle.is_file());
}

#[test]
fn usage_errors_exit_with_two() {
    let c = case("seal-cli-usage");
    let ws = path(&c.ws);
    let out = path(&c.tmp.path().join("sealed"));
    let bundle = path(&c.tmp.path().join("history.bundle"));

    let missing = run(&["seal", "--workspace", &ws, "--out", &out]);
    assert_eq!(missing.status.code(), Some(2));
    assert!(text(&missing.stderr).contains("--bundle"));

    let inside = path(&c.ws.join("sealed"));
    let nested = run(&[
        "seal",
        "--workspace",
        &ws,
        "--out",
        &inside,
        "--bundle",
        &bundle,
    ]);
    assert_eq!(nested.status.code(), Some(2));
    assert!(text(&nested.stderr).contains("inside the workspace"));

    let no_ws = run(&[
        "seal",
        "--workspace",
        &path(&c.tmp.path().join("missing")),
        "--out",
        &out,
        "--bundle",
        &bundle,
    ]);
    assert_eq!(no_ws.status.code(), Some(2));
    assert!(!c.tmp.path().join("sealed").exists());
}
