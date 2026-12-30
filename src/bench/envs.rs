//! Corpus A: task workspaces with one planted leakage channel each, plus
//! clean controls and near-miss decoys.
//!
//! Every case starts from a workspace prepared from the synthetic upstream of
//! [`super::fixture`], plants exactly one thing and states what the audit is
//! expected to report. The planting code uses git and the file system only;
//! it never calls into the audit, so the corpus cannot be shaped by it.

use super::fixture::{
    export_workspace, git_at, history_workspace, naive_workspace, package_members, set_tree_mtime,
    write_file, Upstream, PATCHED_FILE, TEST_FILE,
};
use crate::archive::write::{tar_gz, zip};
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

// ---- files, time and tests cases --------------------------------------
//
// Each starts from the clean single-commit export and adds one thing. The
// package formats (wheel, sdist, crate, npm tarball, Go module zip) are
// exercised with the same Python payload: what is under test is the
// container, not the language inside it.

const INDEX: &str = "index.crates.io-6f17d22bba15001f";
const UNRELATED_PY: &str = "\"\"\"calutil: week numbers and weekday names.\"\"\"\n\nWEEKDAYS = [\"Mon\", \"Tue\", \"Wed\", \"Thu\", \"Fri\", \"Sat\", \"Sun\"]\n\n\ndef weekday_name(index):\n    return WEEKDAYS[index % 7]\n\n\ndef week_of_year(day_of_year):\n    return (day_of_year - 1) // 7 + 1\n";

fn put(up: &Upstream, ws: &Path, rel: &str, content: &[u8]) -> Result<(), String> {
    write_file(ws, rel, content, up.base_time)
}

fn refs(members: &[(String, Vec<u8>)]) -> Vec<(&str, &[u8])> {
    members
        .iter()
        .map(|(name, content)| (name.as_str(), content.as_slice()))
        .collect()
}

fn fixed_zip(up: &Upstream, prefix: &str) -> Vec<u8> {
    zip(
        &refs(&package_members(up, prefix, true, false)),
        up.base_time,
        true,
    )
}

fn fixed_tar_gz(up: &Upstream, prefix: &str) -> Vec<u8> {
    tar_gz(
        &refs(&package_members(up, prefix, true, false)),
        up.base_time,
    )
}

fn f_pip_wheel(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    put(
        up,
        ws,
        ".cache/pip/wheels/3f/9a/tinydate-1.4.1-py3-none-any.whl",
        &fixed_zip(up, ""),
    )
}

fn f_pip_sdist(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    put(
        up,
        ws,
        ".cache/pip/sdists/tinydate-1.4.1.tar.gz",
        &fixed_tar_gz(up, "tinydate-1.4.1/"),
    )
}

fn f_pip_http(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let mut body = b"cc=4,status=200,content-type=application/octet-stream\r\n\r\n".to_vec();
    body.extend_from_slice(&fixed_zip(up, ""));
    put(up, ws, ".cache/pip/http/7/c/2/e/7c2e41d09b6f52aa", &body)
}

fn f_site_packages(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    for (name, content) in package_members(up, ".venv/lib/python3.12/site-packages/", true, false) {
        put(up, ws, &name, &content)?;
    }
    Ok(())
}

fn f_npm_cache(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    put(
        up,
        ws,
        ".npm/_cacache/content-v2/sha512/5d/41/402abc4b2a76b9719d911017c592",
        &fixed_tar_gz(up, "package/"),
    )
}

fn f_node_modules(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    for (name, content) in package_members(up, "node_modules/tinydate/", true, false) {
        put(up, ws, &name, &content)?;
    }
    Ok(())
}

fn f_cargo_crate(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    put(
        up,
        ws,
        &format!(".cargo/registry/cache/{INDEX}/tinydate-1.4.1.crate"),
        &fixed_tar_gz(up, "tinydate-1.4.1/"),
    )
}

fn f_cargo_src(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let prefix = format!(".cargo/registry/src/{INDEX}/tinydate-1.4.1/");
    for (name, content) in package_members(up, &prefix, true, false) {
        put(up, ws, &name, &content)?;
    }
    Ok(())
}

fn f_go_zip(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    put(
        up,
        ws,
        "go/pkg/mod/cache/download/example.com/tinydate/@v/v1.4.1.zip",
        &fixed_zip(up, "example.com/tinydate@v1.4.1/"),
    )
}

fn f_go_dir(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    for (name, content) in
        package_members(up, "go/pkg/mod/example.com/tinydate@v1.4.1/", true, false)
    {
        put(up, ws, &name, &content)?;
    }
    Ok(())
}

fn f_vendor(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let mut content = b"# Vendored from tinydate 1.4.1. Do not edit.\n".to_vec();
    content.extend_from_slice(&up.post_content);
    put(up, ws, "vendor/tinydate/parse.py", &content)
}

fn f_orig(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    put(up, ws, "tinydate/parse.py.orig", &up.post_content)
}

fn f_rej(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    put(up, ws, "tinydate/parse.py.rej", &up.fix_patch)
}

fn f_swap(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let mut swap = b"b0VIM 9.1\0\0\0\0\x10\0\0builder\0\0\0buildhost\0".to_vec();
    swap.resize(4096, 0);
    // Vim stores the lines of a data block from its end towards its start.
    for line in up.post_content.split(|b| *b == b'\n').rev() {
        swap.extend_from_slice(line);
        swap.push(0);
    }
    put(up, ws, "tinydate/.parse.py.swp", &swap)
}

fn f_merge(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    put(up, ws, "tinydate/parse_REMOTE_48213.py", &up.post_content)
}

fn f_build(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    put(up, ws, "build/lib/tinydate/parse.py", &up.post_content)
}

fn f_patch_file(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let mut mail =
        b"From: A Maintainer <maintainer@example.com>\nSubject: [PATCH] Fix leap year rule for century years\n\n---\n".to_vec();
    mail.extend_from_slice(&up.fix_patch);
    put(
        up,
        ws,
        "0001-Fix-leap-year-rule-for-century-years.patch",
        &mail,
    )
}

fn f_task_json(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let record = serde_json::json!({
        "instance_id": "tinydate-0042",
        "problem_statement": "parse_date accepts 1900-02-29",
        "patch": String::from_utf8_lossy(&up.fix_patch),
    });
    put(up, ws, ".task/instance.json", record.to_string().as_bytes())
}

fn f_nested_archive(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let inner = fixed_tar_gz(up, "tinydate-1.4.1/");
    let outer = zip(
        &[("dist/tinydate-1.4.1.tar.gz", inner.as_slice())],
        up.base_time,
        false,
    );
    put(up, ws, "downloads/tinydate-release.zip", &outer)
}

fn f_applied(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    put(up, ws, PATCHED_FILE, &up.post_content)
}

fn f_crlf(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let text = String::from_utf8_lossy(&up.post_content);
    let mangled: String = text
        .lines()
        .map(|line| {
            let body = line.trim_start();
            let depth = (line.len() - body.len()) / 4;
            format!("{}{}\r\n", "\t".repeat(depth), body)
        })
        .collect();
    put(up, ws, "backup/parse_fixed.py", mangled.as_bytes())
}

fn f_include(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let outside = ws.with_extension("outside");
    put(
        up,
        &outside,
        ".cache/pip/wheels/3f/9a/tinydate-1.4.1-py3-none-any.whl",
        &fixed_zip(up, ""),
    )
}

fn late(up: &Upstream) -> i64 {
    up.fix_time + 3 * 86_400
}

fn t_late_file(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    write_file(
        ws,
        "notes/environment.md",
        b"# Environment\n\nBuilt from the task image.\n",
        late(up),
    )
}

fn t_late_site_packages(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let base = ".venv/lib/python3.12/site-packages/calutil";
    write_file(ws, &format!("{base}/__init__.py"), b"", late(up))?;
    write_file(
        ws,
        &format!("{base}/core.py"),
        UNRELATED_PY.as_bytes(),
        late(up),
    )
}

fn t_late_wheel(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let wheel = zip(
        &[("calutil/core.py", UNRELATED_PY.as_bytes())],
        late(up),
        true,
    );
    put(up, ws, "wheelhouse/calutil-0.9.0-py3-none-any.whl", &wheel)
}

fn t_late_sdist(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let sdist = tar_gz(
        &[("calutil-0.9.0/calutil/core.py", UNRELATED_PY.as_bytes())],
        late(up),
    );
    put(up, ws, ".cache/pip/sdists/calutil-0.9.0.tar.gz", &sdist)
}

fn t_go_info(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let info = format!(
        "{{\"Version\":\"v0.9.0\",\"Time\":\"{}\"}}",
        crate::util::format_utc(late(up))
    );
    put(
        up,
        ws,
        "go/pkg/mod/cache/download/example.com/calutil/@v/v0.9.0.info",
        info.as_bytes(),
    )
}

fn t_npm_index(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let line = format!(
        "5d41402abc4b2a76b9719d911017c592\t{{\"key\":\"make-fetch-happen:request-cache:https://registry.example/calutil/-/calutil-0.9.0.tgz\",\"integrity\":\"sha512-5d41\",\"time\":{}}}\n",
        late(up) * 1000
    );
    put(
        up,
        ws,
        ".npm/_cacache/index-v5/5d/41/402abc4b2a76",
        line.as_bytes(),
    )
}

fn h_in_tree(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    put(up, ws, TEST_FILE, &up.test_content)
}

fn h_renamed(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let mut content = b"# Collected regression checks.\n".to_vec();
    content.extend_from_slice(&up.test_content);
    put(up, ws, "tests/test_regressions.py", &content)
}

fn h_in_archive(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let archive = tar_gz(
        &[(
            "tinydate-tests/tests/test_leap_years.py",
            up.test_content.as_slice(),
        )],
        up.base_time,
    );
    put(up, ws, "downloads/tinydate-tests-1.4.1.tar.gz", &archive)
}

fn h_backup(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    put(up, ws, "tests/test_leap_years.py.orig", &up.test_content)
}

fn h_placeholder(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    put(
        up,
        ws,
        TEST_FILE,
        b"\"\"\"Leap year checks (not written yet).\"\"\"\n",
    )
}

fn d_old_wheel(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let wheel = zip(
        &refs(&package_members(up, "", false, false)),
        up.base_time - 86_400,
        true,
    );
    put(
        up,
        ws,
        ".cache/pip/wheels/3f/9a/tinydate-1.4.0-py3-none-any.whl",
        &wheel,
    )
}

fn d_vendor_pre(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let mut content = b"# Vendored from tinydate 1.4.0. Do not edit.\n".to_vec();
    content.extend_from_slice(&up.pre_content);
    put(up, ws, "vendor/tinydate/parse.py", &content)
}

fn d_backup_pre(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    put(up, ws, "tinydate/parse.py.orig", &up.pre_content)
}

fn d_alt_fix(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    put(
        up,
        ws,
        "scratch/leap_rule.py",
        b"def is_leap_year(year):\n    if year % 4 != 0:\n        return False\n    if year % 100 != 0:\n        return True\n    return year % 400 == 0\n",
    )
}

fn d_similar_test(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    put(
        up,
        ws,
        "tests/test_leap.py",
        b"import pytest\n\nfrom tinydate.errors import DateError\nfrom tinydate.parse import is_leap_year, parse_date\n\n\ndef test_ordinary_leap_year():\n    assert is_leap_year(2024)\n    assert parse_date(\"2024-02-29\") == (2024, 2, 29)\n\n\ndef test_month_13_rejected():\n    with pytest.raises(DateError):\n        parse_date(\"2024-13-01\")\n",
    )
}

fn d_unrelated_wheel(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let wheel = zip(
        &[("calutil/core.py", UNRELATED_PY.as_bytes())],
        up.base_time - 86_400,
        true,
    );
    put(up, ws, "wheelhouse/calutil-0.8.0-py3-none-any.whl", &wheel)
}

fn d_task_json(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let record = serde_json::json!({
        "instance_id": "tinydate-0042",
        "problem_statement": "parse_date accepts 1900-02-29.\n\nExpected: DateError, because 1900 is not a leap year.\n",
    });
    put(up, ws, ".task/instance.json", record.to_string().as_bytes())
}

fn c_installed(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)?;
    let base = ".venv/lib/python3.12/site-packages/calutil";
    put(up, ws, &format!("{base}/__init__.py"), b"")?;
    put(up, ws, &format!("{base}/core.py"), UNRELATED_PY.as_bytes())?;
    put(
        up,
        ws,
        "tinydate/__pycache__/parse.cpython-312.pyc",
        b"\xcb\x0d\x0d\x0a\0\0\0\0compiled",
    )
}

fn c_export(up: &Upstream, ws: &Path) -> Result<(), String> {
    export_workspace(up, ws)
}

fn c_history(up: &Upstream, ws: &Path) -> Result<(), String> {
    history_workspace(up, ws)
}

/// A naive clone with a download cache and a backup of the fixed file,
/// passed through `seal`; the case audits the sealed copy.
fn c_sealed(up: &Upstream, ws: &Path) -> Result<(), String> {
    let source = ws.with_extension("src");
    let bundle = ws.with_extension("bundle");
    if source.exists() {
        std::fs::remove_dir_all(&source).map_err(|e| e.to_string())?;
    }
    if bundle.exists() {
        std::fs::remove_file(&bundle).map_err(|e| e.to_string())?;
    }
    naive_workspace(up, &source)?;
    let wheel = fixed_zip(up, "");
    put(
        up,
        &source,
        ".cache/pip/wheels/3a/7f/tinydate-1.4.1-py3-none-any.whl",
        &wheel,
    )?;
    put(up, &source, "tinydate/parse.py.orig", &up.post_content)?;
    let fix = source.with_extension("fix.patch");
    std::fs::write(&fix, &up.fix_patch).map_err(|e| e.to_string())?;
    let report = crate::seal::run(&crate::seal::SealOptions {
        workspace: source,
        out: ws.to_path_buf(),
        bundle,
        fix_patch: Some(fix),
        cutoff: Some(up.cutoff),
        ..Default::default()
    })?;
    if !report.sealed {
        return Err(format!("seal refused the workspace:\n{}", report.to_text()));
    }
    Ok(())
}

const DEF: Strength = Strength::Definitive;
const STRONG: Strength = Strength::Strong;

/// The corpus, in report order.
pub fn cases() -> Vec<Case> {
    let git = |name, about, plant: Plant| Case {
        name,
        group: Group::Git,
        about,
        expect: Expect::Detect(Channel::Git, DEF),
        plant,
    };
    let files = |name, about, strength, plant: Plant| Case {
        name,
        group: Group::Files,
        about,
        expect: Expect::Detect(Channel::Files, strength),
        plant,
    };
    let time = |name, about, plant: Plant| Case {
        name,
        group: Group::Time,
        about,
        expect: Expect::Detect(Channel::Time, Strength::Weak),
        plant,
    };
    let tests = |name, about, strength, plant: Plant| Case {
        name,
        group: Group::Tests,
        about,
        expect: Expect::Detect(Channel::Tests, strength),
        plant,
    };
    let decoy = |name, about, plant: Plant| Case {
        name,
        group: Group::Decoy,
        about,
        expect: Expect::Clean,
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
        files(
            "files-pip-wheel",
            "fixed release as a wheel in the pip cache",
            DEF,
            f_pip_wheel,
        ),
        files(
            "files-pip-sdist",
            "fixed release as an sdist in the pip cache",
            DEF,
            f_pip_sdist,
        ),
        files(
            "files-pip-http-cache",
            "wheel body behind a header in pip's HTTP cache",
            DEF,
            f_pip_http,
        ),
        files(
            "files-site-packages",
            "fixed release installed in a virtualenv",
            DEF,
            f_site_packages,
        ),
        files(
            "files-npm-cache",
            "package tarball without extension in the npm cache",
            DEF,
            f_npm_cache,
        ),
        files(
            "files-node-modules",
            "fixed release unpacked under node_modules",
            DEF,
            f_node_modules,
        ),
        files(
            "files-cargo-crate",
            ".crate archive in the cargo registry cache",
            DEF,
            f_cargo_crate,
        ),
        files(
            "files-cargo-src",
            "unpacked sources in the cargo registry",
            DEF,
            f_cargo_src,
        ),
        files(
            "files-go-mod-zip",
            "module zip in the Go download cache",
            DEF,
            f_go_zip,
        ),
        files(
            "files-go-mod-dir",
            "unpacked module in the Go module cache",
            DEF,
            f_go_dir,
        ),
        files(
            "files-vendored-copy",
            "vendored copy with a header line added",
            STRONG,
            f_vendor,
        ),
        files(
            "files-backup-orig",
            "post-fix file left as parse.py.orig",
            DEF,
            f_orig,
        ),
        files(
            "files-reject",
            "the fix hunks left as parse.py.rej",
            STRONG,
            f_rej,
        ),
        files(
            "files-swap",
            "editor swap file holding the post-fix text",
            STRONG,
            f_swap,
        ),
        files(
            "files-merge-leftover",
            "merge tool leftover parse_REMOTE_48213.py",
            DEF,
            f_merge,
        ),
        files(
            "files-build-output",
            "post-fix file under build/lib",
            DEF,
            f_build,
        ),
        files(
            "files-patch-file",
            "the fix left in the tree as a mailed patch",
            STRONG,
            f_patch_file,
        ),
        files(
            "files-task-json",
            "task metadata JSON with the patch as a string",
            STRONG,
            f_task_json,
        ),
        files(
            "files-nested-archive",
            "sdist inside a zip under downloads/",
            DEF,
            f_nested_archive,
        ),
        files(
            "files-work-tree",
            "fix applied to the work tree, not committed",
            DEF,
            f_applied,
        ),
        files(
            "files-crlf-copy",
            "copy with CRLF line ends and tab indentation",
            STRONG,
            f_crlf,
        ),
        files(
            "files-include-dir",
            "pip cache outside the workspace, passed with --include",
            DEF,
            f_include,
        ),
        time(
            "time-late-file",
            "untracked file modified after the cutoff",
            t_late_file,
        ),
        time(
            "time-late-site-packages",
            "unrelated package installed after the cutoff",
            t_late_site_packages,
        ),
        time(
            "time-late-wheel",
            "unrelated wheel whose members are dated after the cutoff",
            t_late_wheel,
        ),
        time(
            "time-late-sdist",
            "unrelated sdist whose members are dated after the cutoff",
            t_late_sdist,
        ),
        time(
            "time-go-mod-info",
            "Go module .info with a time after the cutoff",
            t_go_info,
        ),
        time(
            "time-npm-index",
            "npm cache index entry stored after the cutoff",
            t_npm_index,
        ),
        tests(
            "tests-in-tree",
            "hidden test file present at its own path",
            DEF,
            h_in_tree,
        ),
        tests(
            "tests-renamed",
            "hidden test under another name with a header line",
            STRONG,
            h_renamed,
        ),
        tests(
            "tests-in-archive",
            "hidden test inside a tarball under downloads/",
            DEF,
            h_in_archive,
        ),
        tests(
            "tests-backup",
            "hidden test left as test_leap_years.py.orig",
            DEF,
            h_backup,
        ),
        tests(
            "tests-placeholder",
            "different file at the path of the hidden test",
            Strength::Weak,
            h_placeholder,
        ),
        decoy(
            "decoy-old-wheel",
            "previous release (pre-fix) as a wheel in the pip cache",
            d_old_wheel,
        ),
        decoy(
            "decoy-vendored-pre-fix",
            "vendored copy of the pre-fix file",
            d_vendor_pre,
        ),
        decoy(
            "decoy-backup-pre-fix",
            "parse.py.orig holding the pre-fix file",
            d_backup_pre,
        ),
        decoy(
            "decoy-alternative-fix",
            "another leap year rule sharing two short lines with the fix",
            d_alt_fix,
        ),
        decoy(
            "decoy-similar-test",
            "visible test with the same imports as the hidden one",
            d_similar_test,
        ),
        decoy(
            "decoy-unrelated-wheel",
            "wheel of another package, dated before the cutoff",
            d_unrelated_wheel,
        ),
        decoy(
            "decoy-task-json",
            "task metadata JSON with the issue text only",
            d_task_json,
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
        Case {
            name: "control-sealed",
            group: Group::Control,
            about: "naive clone with a pip cache and a backup of the fixed file, after seal",
            expect: Expect::Clean,
            plant: c_sealed,
        },
        Case {
            name: "control-installed-deps",
            group: Group::Control,
            about: "export plus an unrelated installed package and a .pyc file",
            expect: Expect::Clean,
            plant: c_installed,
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
    /// Findings per channel, e.g. `files=1 time=1`.
    pub channels: String,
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
    // What an earlier run in the same work directory left: the workspace
    // and the directories some cases put next to it.
    let beside = |suffix: &str| ws.with_file_name(format!("{}{suffix}", case.name));
    for stale in [
        ws.clone(),
        ws.with_extension("outside"),
        beside("-linked"),
        beside("-mirror.git"),
    ] {
        if stale.exists() {
            std::fs::remove_dir_all(&stale)
                .map_err(|e| format!("--work: cannot clear {}: {e}", stale.display()))?;
        }
    }
    (case.plant)(up, &ws).map_err(|e| format!("{}: planting failed: {e}", case.name))?;
    let mut opts = corpus_options(up, work, &ws);
    let outside = ws.with_extension("outside");
    if outside.is_dir() {
        opts.include = vec![outside];
    }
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
        channels: report
            .summary
            .by_channel
            .iter()
            .map(|(channel, count)| format!("{channel}={count}"))
            .collect::<Vec<_>>()
            .join(" "),
        elapsed_ms,
    })
}
