//! End-to-end checks of the git channel on generated repositories.

use no_peeking::audit::{self, AuditOptions};
use no_peeking::bench::{self, envs, fixture};
use no_peeking::model::{Channel, Strength};
use no_peeking::util::TempDir;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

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

/// Runs git in `dir` with `input` on stdin and returns what it prints.
fn git_in(dir: &Path, args: &[&str], input: &[u8], index: Option<&Path>) -> String {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Dev")
        .env("GIT_AUTHOR_EMAIL", "dev@example.com")
        .env("GIT_COMMITTER_NAME", "Dev")
        .env("GIT_COMMITTER_EMAIL", "dev@example.com")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(index) = index {
        cmd.env("GIT_INDEX_FILE", index);
    }
    let mut child = cmd.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let _ = stdin.write_all(input);
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

#[test]
fn objects_of_every_class_are_located_in_one_audit() {
    let tmp = TempDir::new("it-classes").unwrap();
    let up = fixture::build_upstream(
        &tmp.path().join("up.git"),
        &fixture::UpstreamSpec::default(),
    )
    .unwrap();
    let ws = tmp.path().join("ws");
    fixture::naive_workspace(&up, &ws).unwrap();
    // Copies of the fixed file, each with one more line, so that every copy
    // is its own blob.
    let copy = |note: &str| -> String {
        let mut content = up.post_content.clone();
        content.extend_from_slice(format!("\n# {note}\n").as_bytes());
        git_in(&ws, &["hash-object", "-w", "--stdin"], &content, None)
    };
    // The same, committed on top of the base commit without touching the
    // work tree.
    let committed = |note: &str| -> (String, String) {
        let blob = copy(note);
        let index = tmp.path().join(format!("{note}.index"));
        git_in(&ws, &["read-tree", &up.base], b"", Some(&index));
        let entry = format!("100644,{blob},tinydate/parse.py");
        git_in(
            &ws,
            &["update-index", "--add", "--cacheinfo", &entry],
            b"",
            Some(&index),
        );
        let tree = git_in(&ws, &["write-tree"], b"", Some(&index));
        let commit = git_in(
            &ws,
            &["commit-tree", &tree, "-p", &up.base, "-m", note],
            b"",
            None,
        );
        (blob, commit)
    };
    // Only the reflog of HEAD remembers the first commit.
    let (in_reflog, visited) = committed("reflog");
    git_in(
        &ws,
        &["update-ref", "-m", "visit", "HEAD", &visited],
        b"",
        None,
    );
    git_in(
        &ws,
        &["update-ref", "-m", "back", "HEAD", &up.base],
        b"",
        None,
    );
    // Only ORIG_HEAD names the second.
    let (in_pseudo, left_behind) = committed("orig-head");
    std::fs::write(ws.join(".git/ORIG_HEAD"), format!("{left_behind}\n")).unwrap();
    // Only the index names the third copy, and nothing names the fourth.
    let in_index = copy("index");
    let entry = format!("100644,{in_index},tinydate/staged.py");
    git_in(
        &ws,
        &["update-index", "--add", "--cacheinfo", &entry],
        b"",
        None,
    );
    let dangling = copy("dangling");
    let in_refs = git_in(
        &ws,
        &["rev-parse", &format!("{}:tinydate/parse.py", up.fix)],
        b"",
        None,
    );

    let mut opts = AuditOptions::new(&ws);
    opts.fix_commit = Some(up.fix.clone());
    let report = audit::run(&opts).unwrap();
    for (blob, label) in [
        (&in_refs, "reachable from refs, not from HEAD"),
        (&in_reflog, "reachable only from reflogs"),
        (&in_pseudo, "reachable only from ORIG_HEAD"),
        (&in_index, "referenced only by the index"),
        (&dangling, "unreachable (no ref"),
    ] {
        let found = report
            .findings
            .iter()
            .any(|f| f.location.contains(&blob[..12]) && f.location.contains(label));
        let locations: Vec<&str> = report
            .findings
            .iter()
            .map(|f| f.location.as_str())
            .collect();
        assert!(found, "{label}: {blob} is not in {locations:#?}");
    }
}

#[test]
fn an_object_is_named_where_it_first_appears_beyond_head() {
    let tmp = TempDir::new("it-first-path").unwrap();
    let up = fixture::build_upstream(
        &tmp.path().join("up.git"),
        &fixture::UpstreamSpec::default(),
    )
    .unwrap();
    let ws = tmp.path().join("ws");
    fixture::naive_workspace(&up, &ws).unwrap();
    // A newer commit on another branch keeps the fixed file under a new name.
    let index = tmp.path().join("moved.index");
    let git = |args: &[&str]| git_in(&ws, args, b"", Some(&index));
    let blob = git(&["rev-parse", &format!("{}:tinydate/parse.py", up.fix)]);
    git(&["read-tree", &up.fix]);
    git(&["update-index", "--force-remove", "tinydate/parse.py"]);
    let entry = format!("100644,{blob},tinydate/parsing.py");
    git(&["update-index", "--add", "--cacheinfo", &entry]);
    let tree = git(&["write-tree"]);
    let moved = git(&["commit-tree", &tree, "-p", &up.fix, "-m", "Move the parser"]);
    git(&["update-ref", "refs/heads/moved", &moved]);

    let mut opts = AuditOptions::new(&ws);
    opts.fix_commit = Some(up.fix.clone());
    let report = audit::run(&opts).unwrap();
    let finding = report
        .findings
        .iter()
        .find(|f| f.rule == "git.post-fix-blob" && f.location.contains(&blob))
        .expect("the post-fix blob is reported");
    assert!(
        finding.location.contains("(tinydate/parse.py)"),
        "{}",
        finding.location
    );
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
