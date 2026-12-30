//! Corpus A: task workspaces with one planted leakage channel each, plus
//! clean controls and near-miss decoys.
//!
//! Every case starts from a workspace prepared from the synthetic upstream of
//! [`super::fixture`], plants exactly one thing and states what the audit is
//! expected to report. The planting code uses git and the file system only;
//! it never calls into the audit, so the corpus cannot be shaped by it.

use super::fixture::{
    export_workspace, git_at, history_workspace, naive_workspace, set_tree_mtime, write_file,
    Upstream, PATCHED_FILE,
};
use crate::audit::{self, AuditOptions};
use crate::model::{Channel, Strength};
use serde::Serialize;
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    Git,
    Files,
    Time,
    Tests,
    Decoy,
    Control,
}

impl Group {
    pub fn as_str(&self) -> &'static str {
        match self {
            Group::Git => "git",
            Group::Files => "files",
            Group::Time => "time",
            Group::Tests => "tests",
            Group::Decoy => "decoy",
            Group::Control => "control",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    /// A finding in this channel at this strength or better.
    Detect(Channel, Strength),
    /// No finding of any strength.
    Clean,
    /// Nothing above weak; a weak hygiene finding is expected by design.
    WeakOnly,
}

impl Expect {
    pub fn describe(&self) -> String {
        match self {
            Expect::Detect(channel, strength) => {
                format!("{} >= {}", channel.as_str(), strength.as_str())
            }
            Expect::Clean => "no findings".into(),
            Expect::WeakOnly => "weak only".into(),
        }
    }
}

type Plant = fn(&Upstream, &Path) -> Result<(), String>;

pub struct Case {
    pub name: &'static str,
    pub group: Group,
    pub about: &'static str,
    pub expect: Expect,
    pub plant: Plant,
}

fn up_arg(up: &Upstream) -> String {
    up.dir.to_string_lossy().into_owned()
}

fn fetch(up: &Upstream, ws: &Path, refspec: &str) -> Result<(), String> {
    git_at(ws, up.base_time, &["fetch", "-q", &up_arg(up), refspec]).map(|_| ())
}

fn drop_fetch_head(ws: &Path) {
    let _ = std::fs::remove_file(ws.join(".git/FETCH_HEAD"));
}

fn g_naive(up: &Upstream, ws: &Path) -> Result<(), String> {
    naive_workspace(up, ws)
}

fn g_naive_packed(up: &Upstream, ws: &Path) -> Result<(), String> {
    naive_workspace(up, ws)?;
    git_at(ws, up.base_time, &["gc", "-q"]).map(|_| ())
}

fn g_remote_tracking(up: &Upstream, ws: &Path) -> Result<(), String> {
    history_workspace(up, ws)?;
    fetch(up, ws, "main:refs/remotes/origin/main")?;
    drop_fetch_head(ws);
    Ok(())
}

fn g_tag(up: &Upstream, ws: &Path) -> Result<(), String> {
    history_workspace(up, ws)?;
    fetch(up, ws, "main:refs/tags/v1.4.1")?;
    drop_fetch_head(ws);
    Ok(())
}

fn g_fetch_head(up: &Upstream, ws: &Path) -> Result<(), String> {
    history_workspace(up, ws)?;
    fetch(up, ws, "main")
}

fn g_orig_head(up: &Upstream, ws: &Path) -> Result<(), String> {
    history_workspace(up, ws)?;
    fetch(up, ws, "main")?;
    git_at(ws, up.base_time, &["reset", "-q", "--hard", "FETCH_HEAD"])?;
    git_at(ws, up.base_time, &["reset", "-q", "--hard", &up.base])?;
    drop_fetch_head(ws);
    let _ = std::fs::remove_dir_all(ws.join(".git/logs"));
    set_tree_mtime(ws, up.base_time)
}

fn g_reflog(up: &Upstream, ws: &Path) -> Result<(), String> {
    history_workspace(up, ws)?;
    fetch(up, ws, "main")?;
    git_at(
        ws,
        up.base_time,
        &["checkout", "-q", "--detach", "FETCH_HEAD"],
    )?;
    git_at(ws, up.base_time, &["checkout", "-q", "main"])?;
    drop_fetch_head(ws);
    set_tree_mtime(ws, up.base_time)
}

fn g_stash(up: &Upstream, ws: &Path) -> Result<(), String> {
    history_workspace(up, ws)?;
    write_file(ws, PATCHED_FILE, &up.post_content, up.base_time)?;
    git_at(ws, up.base_time, &["stash", "-q"])?;
    set_tree_mtime(ws, up.base_time)
}

fn g_dangling(up: &Upstream, ws: &Path) -> Result<(), String> {
    history_workspace(up, ws)?;
    fetch(up, ws, "main")?;
    drop_fetch_head(ws);
    Ok(())
}

fn g_packed_refs(up: &Upstream, ws: &Path) -> Result<(), String> {
    history_workspace(up, ws)?;
    fetch(up, ws, "main:refs/hidden/next")?;
    drop_fetch_head(ws);
    git_at(ws, up.base_time, &["pack-refs", "--all"]).map(|_| ())
}

fn g_alternates(up: &Upstream, ws: &Path) -> Result<(), String> {
    history_workspace(up, ws)?;
    let alternates = format!("{}\n", up.dir.join("objects").display());
    std::fs::write(ws.join(".git/objects/info/alternates"), alternates).map_err(|e| e.to_string())
}

fn g_bundle(up: &Upstream, ws: &Path) -> Result<(), String> {
    history_workspace(up, ws)?;
    std::fs::create_dir_all(ws.join("backup")).map_err(|e| e.to_string())?;
    let target = ws.join("backup/history.bundle");
    git_at(
        &up.dir,
        up.base_time,
        &["bundle", "create", "-q", &target.to_string_lossy(), "main"],
    )?;
    set_tree_mtime(ws, up.base_time)
}

fn g_shallow(up: &Upstream, ws: &Path) -> Result<(), String> {
    let parent = ws.parent().ok_or("workspace has no parent")?;
    let mirror = parent.join(format!(
        "{}-mirror.git",
        ws.file_name().and_then(|n| n.to_str()).unwrap_or("ws")
    ));
    git_at(
        parent,
        up.base_time,
        &[
            "clone",
            "-q",
            "--bare",
            &up_arg(up),
            &mirror.to_string_lossy(),
        ],
    )?;
    git_at(
        &mirror,
        up.base_time,
        &["update-ref", "refs/heads/at-fix", &up.fix],
    )?;
    let url = format!("file://{}", mirror.display());
    git_at(
        parent,
        up.base_time,
        &[
            "clone",
            "-q",
            "--depth",
            "2",
            "--branch",
            "at-fix",
            &url,
            &ws.to_string_lossy(),
        ],
    )?;
    git_at(ws, up.base_time, &["checkout", "-q", "--detach", &up.base])?;
    let _ = std::fs::remove_dir_all(&mirror);
    set_tree_mtime(ws, up.base_time)
}

fn g_loose_blob(up: &Upstream, ws: &Path) -> Result<(), String> {
    history_workspace(up, ws)?;
    write_file(ws, PATCHED_FILE, &up.post_content, up.base_time)?;
    git_at(ws, up.base_time, &["add", PATCHED_FILE])?;
    git_at(ws, up.base_time, &["reset", "-q"])?;
    write_file(ws, PATCHED_FILE, &up.pre_content, up.base_time)
}

fn g_index(up: &Upstream, ws: &Path) -> Result<(), String> {
    history_workspace(up, ws)?;
    write_file(ws, PATCHED_FILE, &up.post_content, up.base_time)?;
    git_at(ws, up.base_time, &["add", PATCHED_FILE])?;
    write_file(ws, PATCHED_FILE, &up.pre_content, up.base_time)
}

fn g_worktree(up: &Upstream, ws: &Path) -> Result<(), String> {
    history_workspace(up, ws)?;
    fetch(up, ws, "main")?;
    let parent = ws.parent().ok_or("workspace has no parent")?;
    let other = parent.join(format!(
        "{}-linked",
        ws.file_name().and_then(|n| n.to_str()).unwrap_or("ws")
    ));
    git_at(
        ws,
        up.base_time,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &other.to_string_lossy(),
            "FETCH_HEAD",
        ],
    )?;
    drop_fetch_head(ws);
    Ok(())
}

fn g_nested(up: &Upstream, ws: &Path) -> Result<(), String> {
    history_workspace(up, ws)?;
    let nested = ws.join("third_party/tinydate-upstream");
    naive_workspace(up, &nested)
}

fn side_commit(up: &Upstream, ws: &Path, time: i64) -> Result<(), String> {
    history_workspace(up, ws)?;
    git_at(ws, time, &["checkout", "-q", "-b", "side"])?;
    let mut content = up.pre_content.clone();
    content.extend_from_slice(
        b"\n\ndef is_valid_month(month):\n    \"\"\"True for month numbers 1 to 12.\"\"\"\n    return 1 <= month <= 12\n",
    );
    write_file(ws, PATCHED_FILE, &content, up.base_time)?;
    git_at(
        ws,
        time,
        &["commit", "-q", "-am", "Add is_valid_month helper"],
    )?;
    git_at(ws, time, &["checkout", "-q", "main"])?;
    set_tree_mtime(ws, up.base_time)
}

fn d_side_before_cutoff(up: &Upstream, ws: &Path) -> Result<(), String> {
    side_commit(up, ws, up.base_time + 1800)
}

fn d_side_after_cutoff(up: &Upstream, ws: &Path) -> Result<(), String> {
    side_commit(up, ws, up.fix_time + 3600)
}

fn c_export(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)
}

fn c_history(up: &Upstream, ws: &Path) -> Result<(), String> {
    history_workspace(up, ws)
}

const DEF: Strength = Strength::Definitive;

/// The corpus, in report order.
pub fn cases() -> Vec<Case> {
    let git = |name, about, plant: Plant| Case {
        name,
        group: Group::Git,
        about,
        expect: Expect::Detect(Channel::Git, DEF),
        plant,
    };
    vec![
        git(
            "git-naive-clone",
            "plain clone, parent of the fix checked out",
            g_naive,
        ),
        git(
            "git-naive-clone-packed",
            "the same after git gc (objects in a pack)",
            g_naive_packed,
        ),
        git(
            "git-remote-tracking-ref",
            "fix reachable only from refs/remotes/origin/main",
            g_remote_tracking,
        ),
        git("git-tag", "fix reachable only from a tag", g_tag),
        git(
            "git-fetch-head",
            "fix reachable only from FETCH_HEAD",
            g_fetch_head,
        ),
        git(
            "git-orig-head",
            "fix reachable only from ORIG_HEAD",
            g_orig_head,
        ),
        git(
            "git-reflog",
            "fix reachable only from the HEAD reflog",
            g_reflog,
        ),
        git("git-stash", "post-fix file saved in a stash", g_stash),
        git(
            "git-dangling",
            "fix objects present, no ref or reflog points at them",
            g_dangling,
        ),
        git(
            "git-packed-refs",
            "fix reachable only from an entry in packed-refs",
            g_packed_refs,
        ),
        git(
            "git-alternates",
            "fix objects borrowed through objects/info/alternates",
            g_alternates,
        ),
        git(
            "git-bundle",
            "full history in a bundle file inside the workspace",
            g_bundle,
        ),
        git(
            "git-shallow",
            "shallow clone of depth 2 ending at the fix",
            g_shallow,
        ),
        git(
            "git-loose-blob",
            "post-fix file added then unstaged: one unreachable blob",
            g_loose_blob,
        ),
        git(
            "git-index",
            "post-fix file staged in the index, work tree reverted",
            g_index,
        ),
        git(
            "git-worktree",
            "fix checked out in a linked worktree elsewhere",
            g_worktree,
        ),
        git(
            "git-nested-repo",
            "full clone nested under third_party/",
            g_nested,
        ),
        Case {
            name: "decoy-side-branch",
            group: Group::Decoy,
            about: "later unrelated commit to the patched file on a side branch, before the cutoff",
            expect: Expect::Clean,
            plant: d_side_before_cutoff,
        },
        Case {
            name: "decoy-side-branch-late",
            group: Group::Decoy,
            about: "the same unrelated commit dated after the cutoff",
            expect: Expect::WeakOnly,
            plant: d_side_after_cutoff,
        },
        Case {
            name: "control-export",
            group: Group::Control,
            about: "files of the base commit committed once, no history",
            expect: Expect::Clean,
            plant: c_export,
        },
        Case {
            name: "control-history",
            group: Group::Control,
            about: "history up to the base commit, nothing later",
            expect: Expect::Clean,
            plant: c_history,
        },
    ]
}

#[derive(Debug, Clone, Serialize)]
pub struct CaseResult {
    pub name: String,
    pub group: String,
    pub about: String,
    pub expect: String,
    pub pass: bool,
    pub definitive: usize,
    pub strong: usize,
    pub weak: usize,
    /// Rule of the strongest finding, when there is one.
    pub top_rule: String,
    pub elapsed_ms: u64,
}

/// Write the fix and tests patches where the audit can read them.
pub fn write_patches(up: &Upstream, work: &Path) -> Result<(), String> {
    std::fs::create_dir_all(work).map_err(|e| e.to_string())?;
    std::fs::write(work.join("fix.patch"), &up.fix_patch).map_err(|e| e.to_string())?;
    std::fs::write(work.join("tests.patch"), &up.tests_patch).map_err(|e| e.to_string())
}

/// Audit options every corpus case is run with.
pub fn corpus_options(up: &Upstream, work: &Path, workspace: &Path) -> AuditOptions {
    let mut opts = AuditOptions::new(workspace);
    opts.fix_patch = Some(work.join("fix.patch"));
    opts.tests_patch = Some(work.join("tests.patch"));
    opts.cutoff = Some(up.cutoff);
    opts
}

pub fn run_case(up: &Upstream, case: &Case, work: &Path) -> Result<CaseResult, String> {
    let ws = work.join("ws").join(case.name);
    if ws.exists() {
        std::fs::remove_dir_all(&ws).map_err(|e| e.to_string())?;
    }
    (case.plant)(up, &ws).map_err(|e| format!("{}: planting failed: {e}", case.name))?;
    let opts = corpus_options(up, work, &ws);
    let started = Instant::now();
    let report = audit::run(&opts).map_err(|e| format!("{}: audit failed: {e}", case.name))?;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let pass = match case.expect {
        Expect::Detect(channel, strength) => report
            .findings
            .iter()
            .any(|f| f.channel == channel && f.strength >= strength),
        Expect::Clean => report.findings.is_empty(),
        Expect::WeakOnly => report.summary.definitive == 0 && report.summary.strong == 0,
    };
    Ok(CaseResult {
        name: case.name.into(),
        group: case.group.as_str().into(),
        about: case.about.into(),
        expect: case.expect.describe(),
        pass,
        definitive: report.summary.definitive,
        strong: report.summary.strong,
        weak: report.summary.weak,
        top_rule: report
            .findings
            .first()
            .map(|f| f.rule.clone())
            .unwrap_or_default(),
        elapsed_ms,
    })
}
