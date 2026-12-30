//! End-to-end checks of the git channel on generated repositories.

use no_peeking::audit::{self, AuditOptions};
use no_peeking::bench::{self, envs, fixture};
use no_peeking::model::{Channel, Strength};
use no_peeking::util::TempDir;
use std::process::Command;

#[test]
fn corpus_cases_behave_as_expected() {
    let tmp = TempDir::new("it-corpus").unwrap();
    let results = bench::run_envs(tmp.path(), None).unwrap();
    assert!(results.len() >= 21);
    for result in &results {
        assert!(result.pass, "{result:?}");
    }
}

#[test]
fn fix_commit_mode_names_the_refs() {
    let tmp = TempDir::new("it-commit").unwrap();
    let up = fixture::build_upstream(
        &tmp.path().join("up.git"),
        &fixture::UpstreamSpec::default(),
    )
    .unwrap();
    let ws = tmp.path().join("ws");
    fixture::naive_workspace(&up, &ws).unwrap();
    let mut opts = AuditOptions::new(&ws);
    opts.fix_commit = Some(up.fix.clone());
    let report = audit::run(&opts).unwrap();
    let by_rule = |rule: &str| report.findings.iter().find(|f| f.rule == rule);
    let present = by_rule("git.fix-commit-present").expect("fix commit finding");
    assert_eq!(present.strength, Strength::Definitive);
    assert_eq!(present.evidence.hash.as_deref(), Some(up.fix.as_str()));
    let refs = by_rule("git.fix-reachable-from-ref").expect("ref finding");
    assert!(
        refs.location.contains("refs/heads/main"),
        "{}",
        refs.location
    );
    assert!(refs.location.contains("refs/remotes/origin/main"));
    // The patch derived from the commit carries full ids: both post-fix files are found.
    let blobs = report
        .findings
        .iter()
        .filter(|f| f.rule == "git.post-fix-blob")
        .count();
    assert_eq!(blobs, 2);
    assert!(report.findings.iter().all(|f| f.channel == Channel::Git));
}

#[test]
fn absent_fix_commit_is_clean_and_abbreviated_ids_are_rejected() {
    let tmp = TempDir::new("it-absent").unwrap();
    let up = fixture::build_upstream(
        &tmp.path().join("up.git"),
        &fixture::UpstreamSpec::default(),
    )
    .unwrap();
    let ws = tmp.path().join("ws");
    fixture::history_workspace(&up, &ws).unwrap();
    let mut opts = AuditOptions::new(&ws);
    opts.fix_commit = Some(up.fix.clone());
    let report = audit::run(&opts).unwrap();
    assert!(report.clean, "{:?}", report.findings);
    assert!(report
        .notes
        .iter()
        .any(|n| n.contains("not in the workspace object store")));
    opts.fix_commit = Some(up.fix[..8].to_string());
    assert!(audit::run(&opts).is_err());
}

#[test]
fn strict_mode_separates_history_from_a_single_commit() {
    let tmp = TempDir::new("it-strict").unwrap();
    let up = fixture::build_upstream(
        &tmp.path().join("up.git"),
        &fixture::UpstreamSpec::default(),
    )
    .unwrap();
    let history = tmp.path().join("history");
    fixture::history_workspace(&up, &history).unwrap();
    let mut opts = AuditOptions::new(&history);
    opts.strict = true;
    let report = audit::run(&opts).unwrap();
    assert!(report
        .findings
        .iter()
        .any(|f| f.rule == "git.history-present"));
    assert!(report.findings.iter().all(|f| f.strength == Strength::Weak));

    let export = tmp.path().join("export");
    fixture::export_workspace(&up, &export).unwrap();
    let mut opts = AuditOptions::new(&export);
    opts.strict = true;
    let report = audit::run(&opts).unwrap();
    assert!(report.clean, "{:?}", report.findings);
}

#[test]
fn patch_that_does_not_apply_still_matches_by_content() {
    // Check out a commit older than the base: the patch context is missing,
    // so no post-fix id can be computed, yet later blobs still contain the fix.
    let tmp = TempDir::new("it-older").unwrap();
    let up = fixture::build_upstream(
        &tmp.path().join("up.git"),
        &fixture::UpstreamSpec::default(),
    )
    .unwrap();
    let ws = tmp.path().join("ws");
    fixture::naive_workspace(&up, &ws).unwrap();
    fixture::git_at(
        &ws,
        up.base_time,
        &["checkout", "-q", "--detach", &format!("{}~3", up.base)],
    )
    .unwrap();
    envs::write_patches(&up, tmp.path()).unwrap();
    let mut opts = AuditOptions::new(&ws);
    opts.fix_patch = Some(tmp.path().join("fix.patch"));
    let report = audit::run(&opts).unwrap();
    assert!(report
        .findings
        .iter()
        .any(|f| f.rule == "git.fix-content" && f.strength == Strength::Strong));
}

#[test]
fn cli_exit_codes_and_formats() {
    let tmp = TempDir::new("it-cli").unwrap();
    let up = fixture::build_upstream(
        &tmp.path().join("up.git"),
        &fixture::UpstreamSpec::default(),
    )
    .unwrap();
    envs::write_patches(&up, tmp.path()).unwrap();
    let naive = tmp.path().join("naive");
    fixture::naive_workspace(&up, &naive).unwrap();
    let clean = tmp.path().join("clean");
    fixture::export_workspace(&up, &clean).unwrap();
    let bin = env!("CARGO_BIN_EXE_no-peeking");
    let fix = tmp.path().join("fix.patch");
    let run = |ws: &std::path::Path, format: &str| {
        Command::new(bin)
            .args(["audit", "--workspace"])
            .arg(ws)
            .arg("--fix")
            .arg(&fix)
            .args(["--format", format])
            .output()
            .unwrap()
    };
    let out = run(&naive, "json");
    assert_eq!(out.status.code(), Some(1));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["schema_version"], "1.0");
    assert_eq!(json["clean"], false);
    let out = run(&naive, "sarif");
    let sarif: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(sarif["version"], "2.1.0");
    let out = run(&clean, "text");
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("result: clean"));
    let out = Command::new(bin)
        .args(["audit", "--workspace", "/nonexistent-dir", "--strict"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let out = Command::new(bin).arg("audit").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}
