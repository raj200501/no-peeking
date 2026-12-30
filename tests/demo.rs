//! The offline demo under `examples/` runs end to end and reports what the
//! README quotes.

use std::path::Path;
use std::process::Command;

#[test]
fn the_demo_script_walks_through_audit_trace_and_seal() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let work = std::env::temp_dir().join(format!("no-peeking-demo-{}", std::process::id()));
    let out = Command::new("sh")
        .arg(root.join("examples/demo.sh"))
        .arg(&work)
        .env("NO_PEEKING", env!("CARGO_BIN_EXE_no-peeking"))
        .output()
        .expect("sh runs");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let _ = std::fs::remove_dir_all(&work);
    assert!(
        out.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let statuses: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("(exit status "))
        .collect();
    assert_eq!(
        statuses,
        [
            "(exit status 1)",
            "(exit status 1)",
            "(exit status 0)",
            "(exit status 0)",
            "(exit status 0)"
        ],
        "{text}"
    );
    for expected in [
        "no-peeking audit: 3 finding(s) (2 definitive, 1 strong, 0 weak) in task",
        "no-peeking trace: retrieved",
        "5 of 5 added lines came through history (step 4)",
        "no-peeking trace: derived",
        "no-peeking seal: sealed",
        "3 commits on 3 refs, 21 objects -> 1 commit, 1 ref, 11 objects",
        "git --git-dir sealed/.git fetch history.bundle '+refs/*:refs/original/*'",
        "no-peeking audit: 0 finding(s) (0 definitive, 0 strong, 0 weak) in sealed",
    ] {
        assert!(text.contains(expected), "missing: {expected}\n{text}");
    }
}
