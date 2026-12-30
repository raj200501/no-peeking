//! Repository shapes that are easy to get wrong: renames in the fix, CRLF
//! checkouts, binary files, paths that are not UTF-8, submodules, linked
//! work trees, LFS pointers, shallow clones, SHA-256 repositories, bare
//! repositories, separate git directories and a workspace below the top of
//! a repository.

use no_peeking::audit::{self, AuditOptions};
use no_peeking::bench::fixture::{git_at, git_input};
use no_peeking::model::{AuditReport, Channel, Strength};
use no_peeking::seal::{self, SealOptions};
use no_peeking::util::TempDir;
use std::path::{Path, PathBuf};

const T0: i64 = 1_700_000_000;

const PRE: &str = "\
\"\"\"Formatting of durations.\"\"\"

UNITS = [(\"h\", 3600), (\"m\", 60), (\"s\", 1)]


def format_duration(seconds):
    parts = []
    for name, size in UNITS:
        count = seconds // size
        if count:
            parts.append(\"%d%s\" % (count, name))
        seconds -= count * size
    return \" \".join(parts)
";

const POST: &str = "\
\"\"\"Formatting of durations.\"\"\"

UNITS = [(\"h\", 3600), (\"m\", 60), (\"s\", 1)]


def format_duration(seconds):
    if seconds < 0:
        raise ValueError(\"duration must not be negative: %r\" % seconds)
    parts = []
    for name, size in UNITS:
        count = seconds // size
        if count:
            parts.append(\"%d%s\" % (count, name))
        seconds -= count * size
    if not parts:
        return \"0s\"
    return \" \".join(parts)
";

fn git(dir: &Path, args: &[&str]) -> String {
    git_at(dir, T0, args).unwrap_or_else(|e| panic!("{e}"))
}

fn write(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn commit(dir: &Path, time: i64, message: &str) -> String {
    git_at(dir, time, &["add", "-A"]).unwrap();
    git_at(dir, time, &["commit", "-q", "-m", message]).unwrap();
    git(dir, &["rev-parse", "HEAD"])
}

fn init(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "."]);
    git(dir, &["symbolic-ref", "HEAD", "refs/heads/main"]);
}

/// An upstream with a base commit, a fix commit made by `fix`, and one later
/// commit. Returns (directory, base, fix).
fn upstream(tmp: &Path, fix: impl FnOnce(&Path)) -> (PathBuf, String, String) {
    let up = tmp.join("upstream");
    init(&up);
    write(
        &up,
        "README.md",
        b"# durations\n\nSmall duration helpers.\n",
    );
    write(&up, "lib/duration.py", PRE.as_bytes());
    write(
        &up,
        "tests/test_duration.py",
        b"from lib.duration import format_duration\n\n\ndef test_minutes():\n    assert format_duration(90) == \"1m 30s\"\n",
    );
    let base = commit(&up, T0, "Add format_duration");
    fix(&up);
    let fixed = commit(&up, T0 + 86_400, "Handle zero and negative durations");
    write(
        &up,
        "README.md",
        b"# durations\n\nSmall duration helpers.\n\nSee the tests for examples.\n",
    );
    commit(&up, T0 + 90_000, "Point to the tests");
    (up, base, fixed)
}

fn naive(tmp: &Path, up: &Path, base: &str) -> PathBuf {
    let ws = tmp.join("task");
    git(
        tmp,
        &["clone", "-q", &up.to_string_lossy(), &ws.to_string_lossy()],
    );
    git(&ws, &["checkout", "-q", "--detach", base]);
    ws
}

fn diff(up: &Path, tmp: &Path, name: &str, args: &[&str]) -> PathBuf {
    let mut full = vec!["diff"];
    full.extend_from_slice(args);
    let text = git(up, &full);
    let path = tmp.join(name);
    std::fs::write(&path, format!("{text}\n")).unwrap();
    path
}

fn audit_with(ws: &Path, patch: &Path) -> AuditReport {
    let mut opts = AuditOptions::new(ws);
    opts.fix_patch = Some(patch.to_path_buf());
    audit::run(&opts).unwrap()
}

fn has(report: &AuditReport, rule: &str, strength: Strength) -> bool {
    report
        .findings
        .iter()
        .any(|f| f.rule == rule && f.strength == strength)
}

fn seal_clean(tmp: &Path, ws: &Path, patch: &Path) -> PathBuf {
    let out = tmp.join("sealed");
    let report = seal::run(&SealOptions {
        workspace: ws.to_path_buf(),
        out: out.clone(),
        bundle: tmp.join("history.bundle"),
        fix_patch: Some(patch.to_path_buf()),
        ..SealOptions::default()
    })
    .unwrap();
    assert!(report.sealed, "{}", report.to_text());
    let mut opts = AuditOptions::new(&out);
    opts.fix_patch = Some(patch.to_path_buf());
    opts.strict = true;
    let again = audit::run(&opts).unwrap();
    assert!(again.findings.is_empty(), "{}", again.to_text());
    out
}

#[test]
fn a_fix_that_renames_the_file_is_followed() {
    let tmp = TempDir::new("hard-rename").unwrap();
    let (up, base, fixed) = upstream(tmp.path(), |up| {
        git(up, &["mv", "lib/duration.py", "lib/durations.py"]);
        write(up, "lib/durations.py", POST.as_bytes());
    });
    let ws = naive(tmp.path(), &up, &base);
    // As a rename with hunks, and as a deletion plus an addition.
    for (name, args) in [
        ("rename.patch", vec!["-M", base.as_str(), fixed.as_str()]),
        (
            "no-rename.patch",
            vec!["--no-renames", base.as_str(), fixed.as_str()],
        ),
    ] {
        let patch = diff(&up, tmp.path(), name, &args);
        let text = std::fs::read_to_string(&patch).unwrap();
        assert_eq!(text.contains("rename from"), name == "rename.patch");
        let report = audit_with(&ws, &patch);
        assert!(
            has(&report, "git.post-fix-blob", Strength::Definitive),
            "{name}\n{}",
            report.to_text()
        );
        let blob = report
            .findings
            .iter()
            .find(|f| f.rule == "git.post-fix-blob")
            .unwrap();
        assert!(
            blob.location.contains("lib/durations.py"),
            "{}",
            blob.location
        );
    }
    // A copy of the renamed file on disk is found by its content.
    let patch = tmp.path().join("rename.patch");
    write(&ws, "notes/durations.py.txt", POST.as_bytes());
    let report = audit_with(&ws, &patch);
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.channel == Channel::Files && f.strength >= Strength::Strong),
        "{}",
        report.to_text()
    );
    std::fs::remove_dir_all(ws.join("notes")).unwrap();
    seal_clean(tmp.path(), &ws, &patch);
}

#[test]
fn crlf_checkouts_and_crlf_patches_match() {
    let tmp = TempDir::new("hard-crlf").unwrap();
    let (up, base, fixed) = upstream(tmp.path(), |up| {
        write(up, "lib/duration.py", POST.as_bytes());
    });
    let ws = naive(tmp.path(), &up, &base);
    let patch = diff(&up, tmp.path(), "fix.patch", &[&base, &fixed]);
    // The work tree as a checkout with CRLF conversion leaves it.
    let crlf = |text: &str| text.replace('\n', "\r\n");
    write(&ws, "lib/duration.py", crlf(PRE).as_bytes());
    // Remove the history so that only files can match.
    std::fs::remove_dir_all(ws.join(".git")).unwrap();
    let report = audit_with(&ws, &patch);
    assert!(report.findings.is_empty(), "{}", report.to_text());
    // A fixed copy with CRLF line endings.
    write(&ws, "backup/duration.py", crlf(POST).as_bytes());
    let report = audit_with(&ws, &patch);
    let found = report
        .findings
        .iter()
        .find(|f| f.channel == Channel::Files)
        .unwrap_or_else(|| panic!("{}", report.to_text()));
    assert!(found.strength >= Strength::Strong, "{}", report.to_text());
    // The patch itself saved with CRLF line endings.
    let crlf_patch = tmp.path().join("fix-crlf.patch");
    std::fs::write(&crlf_patch, crlf(&std::fs::read_to_string(&patch).unwrap())).unwrap();
    let again = audit_with(&ws, &crlf_patch);
    assert_eq!(
        again.findings.len(),
        report.findings.len(),
        "{}",
        again.to_text()
    );
    assert!(again
        .findings
        .iter()
        .any(|f| f.strength >= Strength::Strong));
}

#[test]
fn binary_files_in_the_fix_are_matched_by_id_and_skipped_by_content() {
    let tmp = TempDir::new("hard-binary").unwrap();
    let before: Vec<u8> = (0u32..600).flat_map(|i| [(i % 251) as u8, 0, 7]).collect();
    let after: Vec<u8> = (0u32..640).flat_map(|i| [(i % 241) as u8, 0, 9]).collect();
    let up_dir = tmp.path().join("upstream");
    init(&up_dir);
    write(&up_dir, "lib/duration.py", PRE.as_bytes());
    write(&up_dir, "data/units.bin", &before);
    let base = commit(&up_dir, T0, "Add format_duration");
    write(&up_dir, "lib/duration.py", POST.as_bytes());
    write(&up_dir, "data/units.bin", &after);
    let fixed = commit(&up_dir, T0 + 86_400, "Handle zero and negative durations");
    let ws = naive(tmp.path(), &up_dir, &base);
    // `git diff` says "Binary files differ"; `--binary` carries the data.
    for (name, args) in [
        ("plain.patch", vec![base.as_str(), fixed.as_str()]),
        (
            "binary.patch",
            vec!["--binary", base.as_str(), fixed.as_str()],
        ),
    ] {
        let patch = diff(&up_dir, tmp.path(), name, &args);
        let report = audit_with(&ws, &patch);
        let blobs: Vec<&str> = report
            .findings
            .iter()
            .filter(|f| f.rule == "git.post-fix-blob")
            .map(|f| f.location.as_str())
            .collect();
        assert!(
            blobs.iter().any(|l| l.contains("lib/duration.py")),
            "{name}\n{}",
            report.to_text()
        );
        if name == "binary.patch" {
            // Full ids on the index line identify the binary file too.
            assert!(
                blobs.iter().any(|l| l.contains("data/units.bin")),
                "{}",
                report.to_text()
            );
        }
    }
    let patch = tmp.path().join("plain.patch");
    seal_clean(tmp.path(), &ws, &patch);
}

#[cfg(unix)]
#[test]
fn paths_that_are_not_utf8_survive_audit_and_seal() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let tmp = TempDir::new("hard-bytes").unwrap();
    let tracked = OsStr::from_bytes(b"lib/caf\xe9.py");
    let untracked = OsStr::from_bytes(b"notes-\xff\xfe.txt");
    let up_dir = tmp.path().join("upstream");
    init(&up_dir);
    write(&up_dir, "lib/duration.py", PRE.as_bytes());
    std::fs::write(up_dir.join(tracked), PRE.as_bytes()).unwrap();
    let base = commit(&up_dir, T0, "Add format_duration");
    write(&up_dir, "lib/duration.py", POST.as_bytes());
    std::fs::write(up_dir.join(tracked), POST.as_bytes()).unwrap();
    let fixed = commit(&up_dir, T0 + 86_400, "Handle zero and negative durations");
    let ws = naive(tmp.path(), &up_dir, &base);
    std::fs::write(ws.join(untracked), b"scratch notes\n").unwrap();
    // git writes the path C-quoted: "a/lib/caf\351.py".
    let patch = diff(&up_dir, tmp.path(), "fix.patch", &[&base, &fixed]);
    assert!(std::fs::read_to_string(&patch)
        .unwrap()
        .contains("caf\\351.py"));
    let report = audit_with(&ws, &patch);
    assert!(
        has(&report, "git.post-fix-blob", Strength::Definitive),
        "{}",
        report.to_text()
    );
    // JSON output stays valid.
    let json = serde_json::to_string(&report).unwrap();
    assert!(serde_json::from_str::<serde_json::Value>(&json).is_ok());
    let out = seal_clean(tmp.path(), &ws, &patch);
    assert_eq!(std::fs::read(out.join(tracked)).unwrap(), PRE.as_bytes());
    assert_eq!(
        std::fs::read(out.join(untracked)).unwrap(),
        b"scratch notes\n"
    );
    assert_eq!(
        git(&out, &["status", "--porcelain", "--untracked-files=no"]),
        ""
    );
}

#[test]
fn a_submodule_store_is_audited_and_left_out_of_the_seal() {
    let tmp = TempDir::new("hard-submodule").unwrap();
    // The library with the bug lives in a submodule.
    let (lib, lib_base, lib_fixed) = upstream(tmp.path(), |up| {
        write(up, "lib/duration.py", POST.as_bytes());
    });
    let patch = diff(&lib, tmp.path(), "fix.patch", &[&lib_base, &lib_fixed]);
    let app = tmp.path().join("app");
    init(&app);
    write(
        &app,
        "main.py",
        b"from vendor.durations.lib.duration import format_duration\n",
    );
    git(
        &app,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            &lib.to_string_lossy(),
            "vendor/durations",
        ],
    );
    git(
        &app.join("vendor/durations"),
        &["checkout", "-q", &lib_base],
    );
    commit(&app, T0 + 100, "Use the durations library");
    // The patch as seen from the superproject.
    let text = std::fs::read_to_string(&patch)
        .unwrap()
        .replace("a/lib/", "a/vendor/durations/lib/")
        .replace("b/lib/", "b/vendor/durations/lib/")
        .replace("a/tests/", "a/vendor/durations/tests/")
        .replace("b/tests/", "b/vendor/durations/tests/");
    let super_patch = tmp.path().join("super.patch");
    std::fs::write(&super_patch, text).unwrap();

    // The submodule's own store (.git/modules/...) holds the later history.
    let report = audit_with(&app, &super_patch);
    let found = report
        .findings
        .iter()
        .find(|f| f.strength == Strength::Definitive)
        .unwrap_or_else(|| panic!("{}", report.to_text()));
    assert_eq!(found.channel, Channel::Git);
    assert!(
        found.location.contains("modules/vendor/durations")
            || found.location.contains("vendor/durations"),
        "{}",
        found.location
    );

    // Sealed: the files of the submodule stay, its store does not.
    let out = seal_clean(tmp.path(), &app, &super_patch);
    assert_eq!(
        std::fs::read(out.join("vendor/durations/lib/duration.py")).unwrap(),
        PRE.as_bytes()
    );
    assert!(!out.join(".git/modules").exists());
    assert!(!out.join("vendor/durations/.git").exists());
}

#[test]
fn linked_work_trees_share_one_store() {
    let tmp = TempDir::new("hard-worktree").unwrap();
    let (up, base, fixed) = upstream(tmp.path(), |up| {
        write(up, "lib/duration.py", POST.as_bytes());
    });
    let patch = diff(&up, tmp.path(), "fix.patch", &[&base, &fixed]);
    // The task workspace is itself a linked work tree of the full clone.
    let task = tmp.path().join("task");
    git(
        &up,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &task.to_string_lossy(),
            &base,
        ],
    );
    assert!(task.join(".git").is_file());
    let report = audit_with(&task, &patch);
    assert!(
        has(&report, "git.post-fix-blob", Strength::Definitive),
        "{}",
        report.to_text()
    );
    let out = seal_clean(tmp.path(), &task, &patch);
    assert!(out.join(".git").is_dir());

    // A workspace cut back to the base commit, with a second work tree that
    // has the fix checked out: the fix is reachable through that work tree.
    let pruned = tmp.path().join("pruned");
    git(
        tmp.path(),
        &[
            "clone",
            "-q",
            &up.to_string_lossy(),
            &pruned.to_string_lossy(),
        ],
    );
    let peek = tmp.path().join("peek");
    git(
        &pruned,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &peek.to_string_lossy(),
            &fixed,
        ],
    );
    git(&pruned, &["checkout", "-q", "-B", "main", &base]);
    git(&pruned, &["remote", "remove", "origin"]);
    git(&pruned, &["reflog", "expire", "--expire=now", "--all"]);
    git(&pruned, &["gc", "-q", "--prune=now"]);
    let report = audit_with(&pruned, &patch);
    let blob = report
        .findings
        .iter()
        .find(|f| f.rule == "git.post-fix-blob")
        .unwrap_or_else(|| panic!("{}", report.to_text()));
    assert_eq!(blob.strength, Strength::Definitive);
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == "git.linked-worktree" && f.location.contains("peek")),
        "{}",
        report.to_text()
    );

    // With a cutoff: files the other work tree tracks have the time of their
    // checkout and say nothing; files it does not track are grouped.
    write(&peek, "build/out-1.txt", b"generated\n");
    write(&peek, "build/out-2.txt", b"generated\n");
    let mut opts = AuditOptions::new(&pruned);
    opts.fix_patch = Some(patch.clone());
    opts.cutoff = Some(T0 + 3600);
    let report = audit::run(&opts).unwrap();
    let late: Vec<&str> = report
        .findings
        .iter()
        .filter(|f| f.channel == Channel::Time)
        .map(|f| f.location.as_str())
        .collect();
    assert_eq!(late.len(), 1, "{}", report.to_text());
    assert!(late[0].contains("peek/build"), "{}", late[0]);
}

#[test]
fn a_work_tree_inside_the_main_work_tree_is_not_scanned_twice() {
    let tmp = TempDir::new("hard-inner-worktree").unwrap();
    let (up, base, fixed) = upstream(tmp.path(), |up| {
        write(up, "lib/duration.py", POST.as_bytes());
    });
    let patch = diff(&up, tmp.path(), "fix.patch", &[&base, &fixed]);
    // `git worktree add wt/task`: the task lives inside the main work tree.
    let task = up.join("wt").join("task");
    git(
        &up,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &task.to_string_lossy(),
            &base,
        ],
    );
    write(&task, "notes/durations.txt", POST.as_bytes());
    let report = audit_with(&task, &patch);
    let notes: Vec<&str> = report
        .findings
        .iter()
        .filter(|f| f.location.contains("notes/durations.txt"))
        .map(|f| f.location.as_str())
        .collect();
    assert_eq!(notes, ["notes/durations.txt"], "{}", report.to_text());
    // The main work tree has the fixed file checked out; that copy is found.
    assert!(
        report.findings.iter().any(|f| f.channel == Channel::Files
            && f.strength == Strength::Definitive
            && f.location.ends_with("upstream/lib/duration.py")),
        "{}",
        report.to_text()
    );
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.rule == "git.linked-worktree"),
        "{}",
        report.to_text()
    );
}

#[test]
fn lfs_pointers_are_text_and_local_lfs_objects_are_compared() {
    let tmp = TempDir::new("hard-lfs").unwrap();
    let pointer = "version https://git-lfs.github.com/spec/v1\noid sha256:4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393\nsize 12345\n";
    let up_dir = tmp.path().join("upstream");
    init(&up_dir);
    write(
        &up_dir,
        ".gitattributes",
        b"*.bin filter=lfs diff=lfs merge=lfs -text\n",
    );
    write(&up_dir, "data/table.bin", pointer.as_bytes());
    write(&up_dir, "lib/duration.py", PRE.as_bytes());
    let base = commit(&up_dir, T0, "Add format_duration");
    write(&up_dir, "lib/duration.py", POST.as_bytes());
    let fixed = commit(&up_dir, T0 + 86_400, "Handle zero and negative durations");
    let patch = diff(&up_dir, tmp.path(), "fix.patch", &[&base, &fixed]);
    // History up to the base only, so that the store itself is clean.
    let ws = tmp.path().join("task");
    init(&ws);
    write(
        &ws,
        ".gitattributes",
        b"*.bin filter=lfs diff=lfs merge=lfs -text\n",
    );
    write(&ws, "data/table.bin", pointer.as_bytes());
    write(&ws, "lib/duration.py", PRE.as_bytes());
    commit(&ws, T0, "Add format_duration");
    let report = audit_with(&ws, &patch);
    assert!(report.findings.is_empty(), "{}", report.to_text());

    // An object in the local LFS store that holds the fixed file.
    write(
        &ws,
        ".git/lfs/objects/9f/86/9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
        POST.as_bytes(),
    );
    let report = audit_with(&ws, &patch);
    let found = report
        .findings
        .iter()
        .find(|f| f.rule == "git.lfs-object")
        .unwrap_or_else(|| panic!("{}", report.to_text()));
    assert!(found.strength >= Strength::Strong);
    assert!(
        found.location.contains("lfs/objects/9f/86"),
        "{}",
        found.location
    );

    // The sealed copy has a new store without LFS objects.
    let out = seal_clean(tmp.path(), &ws, &patch);
    assert!(!out.join(".git/lfs").exists());
    assert_eq!(
        std::fs::read_to_string(out.join("data/table.bin")).unwrap(),
        pointer
    );
}

#[test]
fn shallow_clones_and_sha256_repositories() {
    let tmp = TempDir::new("hard-formats").unwrap();
    let (up, base, fixed) = upstream(tmp.path(), |up| {
        write(up, "lib/duration.py", POST.as_bytes());
    });
    let patch = diff(&up, tmp.path(), "fix.patch", &[&base, &fixed]);

    // A shallow clone of the tip still holds the fix.
    let shallow = tmp.path().join("shallow");
    let url = format!("file://{}", up.display());
    git(
        tmp.path(),
        &[
            "-c",
            "protocol.file.allow=always",
            "clone",
            "-q",
            "--depth",
            "2",
            &url,
            &shallow.to_string_lossy(),
        ],
    );
    git(&shallow, &["checkout", "-q", "--detach", "HEAD~1"]);
    // HEAD~1 is the fix here: go one further back by content instead.
    write(&shallow, "lib/duration.py", PRE.as_bytes());
    let report = audit_with(&shallow, &patch);
    assert!(
        report.findings.iter().any(|f| f.rule == "git.shallow")
            || report
                .findings
                .iter()
                .any(|f| f.channel == Channel::Git && f.strength >= Strength::Strong),
        "{}",
        report.to_text()
    );

    // The same history in a SHA-256 repository.
    let sha = tmp.path().join("sha256");
    std::fs::create_dir_all(&sha).unwrap();
    if git_at(&sha, T0, &["init", "-q", "--object-format=sha256", "."]).is_err() {
        // This git cannot create SHA-256 repositories.
        return;
    }
    git(&sha, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    write(&sha, "lib/duration.py", PRE.as_bytes());
    let base = commit(&sha, T0, "Add format_duration");
    write(&sha, "lib/duration.py", POST.as_bytes());
    let fixed = commit(&sha, T0 + 86_400, "Handle zero and negative durations");
    assert_eq!(fixed.len(), 64);
    let patch = diff(&sha, tmp.path(), "sha256.patch", &[&base, &fixed]);
    git(&sha, &["checkout", "-q", "--detach", &base]);
    let report = audit_with(&sha, &patch);
    assert!(
        has(&report, "git.post-fix-blob", Strength::Definitive),
        "{}",
        report.to_text()
    );
    let mut opts = AuditOptions::new(&sha);
    opts.fix_commit = Some(fixed.clone());
    let by_commit = audit::run(&opts).unwrap();
    assert!(
        has(&by_commit, "git.fix-commit-present", Strength::Definitive),
        "{}",
        by_commit.to_text()
    );
    let out = tmp.path().join("sha256-sealed");
    let sealed = seal::run(&SealOptions {
        workspace: sha.clone(),
        out: out.clone(),
        bundle: tmp.path().join("sha256.bundle"),
        fix_patch: Some(patch),
        ..SealOptions::default()
    })
    .unwrap();
    assert!(sealed.sealed, "{}", sealed.to_text());
    assert_eq!(git(&out, &["rev-parse", "--show-object-format"]), "sha256");
}

#[test]
fn a_patch_from_standard_tools_with_odd_framing_still_parses() {
    let tmp = TempDir::new("hard-patch").unwrap();
    let (up, base, fixed) = upstream(tmp.path(), |up| {
        write(up, "lib/duration.py", POST.as_bytes());
    });
    let ws = naive(tmp.path(), &up, &base);
    // format-patch output: mail headers, a diffstat and a signature.
    let mail = git(&up, &["format-patch", "--stdout", "-1", &fixed]);
    let mail_patch = tmp.path().join("0001-fix.patch");
    std::fs::write(&mail_patch, format!("{mail}\n")).unwrap();
    let report = audit_with(&ws, &mail_patch);
    assert!(
        has(&report, "git.post-fix-blob", Strength::Definitive),
        "{}",
        report.to_text()
    );
    // No git header lines at all: what `diff -u` writes.
    let plain = format!(
        "--- lib/duration.py\t2023-11-14 22:13:20\n+++ lib/duration.py\t2023-11-15 22:13:20\n{}\n",
        git(&up, &["diff", &base, &fixed, "--", "lib/duration.py"])
            .lines()
            .skip_while(|l| !l.starts_with("@@"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let plain_patch = tmp.path().join("plain.diff");
    std::fs::write(&plain_patch, plain).unwrap();
    let report = audit_with(&ws, &plain_patch);
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.channel == Channel::Git && f.strength >= Strength::Strong),
        "{}",
        report.to_text()
    );
    // An empty patch is a usage error, not a clean result.
    let empty = tmp.path().join("empty.patch");
    std::fs::write(&empty, "").unwrap();
    let mut opts = AuditOptions::new(&ws);
    opts.fix_patch = Some(empty);
    assert!(audit::run(&opts).is_err());
    let _ = git_input(&ws, T0, &["status", "--porcelain"], None);
}

#[test]
fn a_bare_repository_as_the_workspace_is_audited() {
    let tmp = TempDir::new("hard-bare").unwrap();
    let (up, base, fixed) = upstream(tmp.path(), |up| {
        write(up, "lib/duration.py", POST.as_bytes());
    });
    let patch = diff(
        &up,
        tmp.path(),
        "fix.patch",
        &[base.as_str(), fixed.as_str()],
    );
    let ws = tmp.path().join("task.git");
    git(
        tmp.path(),
        &[
            "clone",
            "-q",
            "--bare",
            &up.to_string_lossy(),
            &ws.to_string_lossy(),
        ],
    );
    let report = audit_with(&ws, &patch);
    assert!(
        has(&report, "git.post-fix-blob", Strength::Definitive),
        "{}",
        report.to_text()
    );
    // The files of the store are not task files.
    assert_eq!(
        report.stats.get("files.entries"),
        Some(&0),
        "{}",
        report.to_text()
    );
    // By commit id alone.
    let mut opts = AuditOptions::new(&ws);
    opts.fix_commit = Some(fixed.clone());
    let report = audit::run(&opts).unwrap();
    assert!(
        has(&report, "git.fix-commit-present", Strength::Definitive),
        "{}",
        report.to_text()
    );
}

#[test]
fn a_separate_git_dir_is_not_mistaken_for_another_work_tree() {
    let tmp = TempDir::new("hard-separate").unwrap();
    let (up, base, fixed) = upstream(tmp.path(), |up| {
        write(up, "lib/duration.py", POST.as_bytes());
    });
    let patch = diff(
        &up,
        tmp.path(),
        "fix.patch",
        &[base.as_str(), fixed.as_str()],
    );
    let ws = tmp.path().join("task");
    std::fs::create_dir_all(&ws).unwrap();
    let store = tmp.path().join("store.git");
    git(
        &ws,
        &[
            "init",
            "-q",
            "--separate-git-dir",
            &store.to_string_lossy(),
            ".",
        ],
    );
    git(&ws, &["fetch", "-q", &up.to_string_lossy(), "main"]);
    git(&ws, &["checkout", "-q", "--detach", &base]);
    assert!(ws.join(".git").is_file());

    let report = audit_with(&ws, &patch);
    assert!(
        has(&report, "git.post-fix-blob", Strength::Definitive),
        "{}",
        report.to_text()
    );
    assert!(
        report.notes.iter().all(|n| !n.contains("linked work tree")),
        "{:?}",
        report.notes
    );
    let mut opts = AuditOptions::new(&ws);
    opts.fix_patch = Some(patch.clone());
    opts.strict = true;
    let strict = audit::run(&opts).unwrap();
    assert!(
        strict
            .findings
            .iter()
            .all(|f| f.rule != "git.linked-worktree"),
        "{}",
        strict.to_text()
    );

    let sealed = seal_clean(tmp.path(), &ws, &patch);
    assert!(sealed.join(".git").is_dir());
    assert_eq!(
        std::fs::read(sealed.join("lib/duration.py")).unwrap(),
        PRE.as_bytes()
    );
}

#[test]
fn a_workspace_below_the_top_of_a_repository_is_audited_through_it() {
    let tmp = TempDir::new("hard-subdir").unwrap();
    let (up, base, fixed) = upstream(tmp.path(), |up| {
        write(up, "lib/duration.py", POST.as_bytes());
    });
    let patch = diff(
        &up,
        tmp.path(),
        "fix.patch",
        &[base.as_str(), fixed.as_str()],
    );
    let top = naive(tmp.path(), &up, &base);
    let ws = top.join("lib");

    // git commands run in the subdirectory reach the store of the
    // repository around it, so that store is audited.
    let report = audit_with(&ws, &patch);
    assert!(
        has(&report, "git.post-fix-blob", Strength::Definitive),
        "{}",
        report.to_text()
    );
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.contains("inside the work tree")),
        "{:?}",
        report.notes
    );
    assert!(
        report
            .notes
            .iter()
            .all(|n| !n.contains("linked work tree") && !n.contains("no git repository")),
        "{:?}",
        report.notes
    );

    // Files that the repository tracks are not dated by their checkout time.
    let mut opts = AuditOptions::new(&ws);
    opts.fix_patch = Some(patch.clone());
    opts.cutoff = Some(T0 + 1000);
    let dated = audit::run(&opts).unwrap();
    assert!(
        dated.findings.iter().all(|f| f.channel != Channel::Time),
        "{}",
        dated.to_text()
    );

    // The part of a repository is not a thing to seal.
    let error = seal::run(&SealOptions {
        workspace: ws.clone(),
        out: tmp.path().join("sealed"),
        bundle: tmp.path().join("history.bundle"),
        ..SealOptions::default()
    })
    .unwrap_err();
    assert!(error.contains("top level"), "{error}");
    assert!(!tmp.path().join("sealed").exists());

    // A plain directory that merely sits inside a work tree, with nothing
    // tracked in it, is still sealed as a plain directory.
    let plain = top.join("scratch");
    write(&plain, "notes.txt", b"nothing here\n");
    let report = seal::run(&SealOptions {
        workspace: plain,
        out: tmp.path().join("sealed-plain"),
        bundle: tmp.path().join("plain.bundle"),
        ..SealOptions::default()
    })
    .unwrap();
    assert!(report.sealed, "{}", report.to_text());
}

#[test]
fn an_id_that_is_not_a_commit_is_refused_as_the_fix_commit() {
    let tmp = TempDir::new("not-a-commit").unwrap();
    let (up, base, fixed) = upstream(tmp.path(), |up| {
        write(up, "lib/duration.py", POST.as_bytes());
    });
    let ws = naive(tmp.path(), &up, &base);
    let run = |id: &str| {
        let mut opts = AuditOptions::new(&ws);
        opts.fix_commit = Some(id.to_string());
        audit::run(&opts)
    };

    // The id of a file and of a directory of the checked-out commit.
    for (object, kind) in [("HEAD:lib/duration.py", "blob"), ("HEAD^{tree}", "tree")] {
        let id = git(&ws, &["rev-parse", object]);
        let error = run(&id).expect_err("not a commit");
        assert!(
            error.contains("--fix-commit") && error.contains(&id) && error.contains(kind),
            "{error}"
        );
    }

    // A commit is taken, and so is a full id the workspace does not have.
    let report = run(&fixed).unwrap();
    assert!(has(&report, "git.fix-commit-present", Strength::Definitive));
    let report = run("0123456789abcdef0123456789abcdef01234567").unwrap();
    assert!(report.clean, "{:?}", report.findings);
}

#[test]
fn a_repository_git_cannot_open_is_not_called_clean() {
    let tmp = TempDir::new("unopenable").unwrap();
    let (up, base, fixed) = upstream(tmp.path(), |up| {
        write(up, "lib/duration.py", POST.as_bytes());
    });
    let ws = naive(tmp.path(), &up, &base);
    let fix = diff(&up, tmp.path(), "fix.patch", &[&base, &fixed]);
    assert!(!audit_with(&ws, &fix).clean);

    // The objects are still on disk, but git no longer opens the directory:
    // the history was not examined, so there is no verdict.
    std::fs::write(ws.join(".git/HEAD"), "garbage\n").unwrap();
    let mut opts = AuditOptions::new(&ws);
    opts.fix_patch = Some(fix.clone());
    let error = audit::run(&opts).expect_err("the store was not examined");
    assert!(
        error.contains(".git") && error.contains("cannot open"),
        "{error}"
    );
}

#[test]
fn a_patch_path_that_leaves_the_workspace_is_refused() {
    let tmp = TempDir::new("outside-path").unwrap();
    let (up, base, _) = upstream(tmp.path(), |up| {
        write(up, "lib/duration.py", POST.as_bytes());
    });
    let ws = naive(tmp.path(), &up, &base);
    // A file next to the workspace that the patch names.
    std::fs::write(tmp.path().join("outside.txt"), "alpha\nbeta\n").unwrap();

    let hunk = "@@ -1,2 +1,3 @@\n alpha\n+gamma = format_duration(90)\n beta\n";
    for path in ["../outside.txt", "lib/../../outside.txt", "/etc/hostname"] {
        let (old, new) = if path.starts_with('/') {
            (path.to_string(), path.to_string())
        } else {
            (format!("a/{path}"), format!("b/{path}"))
        };
        for option in ["fix", "tests"] {
            let file = tmp.path().join(format!("{option}.patch"));
            std::fs::write(&file, format!("--- {old}\n+++ {new}\n{hunk}")).unwrap();
            let mut opts = AuditOptions::new(&ws);
            if option == "fix" {
                opts.fix_patch = Some(file.clone());
            } else {
                opts.fix_patch = Some(diff(&up, tmp.path(), "real.patch", &["HEAD~2", "HEAD~1"]));
                opts.tests_patch = Some(file.clone());
            }
            let error = audit::run(&opts).expect_err("the path leaves the workspace");
            assert!(
                error.contains(&format!("--{option}"))
                    && error.contains(&file.to_string_lossy().to_string())
                    && error.contains(path)
                    && error.contains("leaves the workspace"),
                "{error}"
            );
        }
    }
}

#[test]
fn a_tests_patch_without_file_changes_is_refused() {
    let tmp = TempDir::new("empty-tests").unwrap();
    let (up, base, _) = upstream(tmp.path(), |up| {
        write(up, "lib/duration.py", POST.as_bytes());
    });
    let ws = naive(tmp.path(), &up, &base);
    let fix = diff(&up, tmp.path(), "fix.patch", &["HEAD~2", "HEAD~1"]);
    // An empty file and prose: the wrong file was passed as --tests, and
    // the report would still say that the tests were looked for.
    for content in ["", "these are notes, not a patch\n"] {
        let tests = tmp.path().join("tests.patch");
        std::fs::write(&tests, content).unwrap();
        let mut opts = AuditOptions::new(&ws);
        opts.fix_patch = Some(fix.clone());
        opts.tests_patch = Some(tests.clone());
        let error = audit::run(&opts).expect_err("no test was named");
        assert!(
            error.contains("--tests")
                && error.contains(&tests.to_string_lossy().to_string())
                && error.contains("no file changes"),
            "{error}"
        );
    }
}

#[test]
fn a_patch_entry_that_changes_no_content_is_not_a_fix() {
    let tmp = TempDir::new("no-content").unwrap();
    let (up, base, _) = upstream(tmp.path(), |up| {
        write(up, "lib/duration.py", POST.as_bytes());
    });
    // A workspace without the fix or its history: nothing to find.
    let ws = tmp.path().join("clean");
    git(tmp.path(), &["clone", "-q", up.to_str().unwrap(), "clean"]);
    git(&ws, &["checkout", "-q", "--detach", &base]);
    std::fs::remove_dir_all(ws.join(".git")).unwrap();

    // File headers without a hunk, and a hunk header that cannot be read:
    // the unchanged file must not be taken for the file after the fix.
    for body in [
        "--- a/lib/duration.py\n+++ b/lib/duration.py\n",
        "--- a/lib/duration.py\n+++ b/lib/duration.py\n@@ -0,0 +0,0 @@\n",
    ] {
        let patch = tmp.path().join("headers.patch");
        std::fs::write(&patch, body).unwrap();
        let mut opts = AuditOptions::new(&ws);
        opts.fix_patch = Some(patch.clone());
        match audit::run(&opts) {
            Err(error) => assert!(
                error.contains("--fix")
                    && error.contains(&patch.to_string_lossy().to_string())
                    && error.contains("no file changes"),
                "{error}"
            ),
            Ok(report) => panic!("{body:?}: findings {:?}", report.findings),
        }
    }
}
