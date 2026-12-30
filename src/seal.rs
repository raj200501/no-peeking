//! `seal`: produce a clean copy of a workspace and prove it clean.
//!
//! What the sealed copy keeps and drops:
//!
//! * **History.** The copy gets a new repository with exactly one commit
//!   whose tree is the tree of the original `HEAD` (same tree id). Only the
//!   objects of that tree are transferred, as one pack; no other commit, ref,
//!   reflog, stash, alternate or config entry comes along. The original
//!   history (every ref and `HEAD`) is written to a bundle outside the copy,
//!   to be restored at scoring time.
//! * **Work tree.** Every tracked file is copied as it is on disk, so local
//!   modifications survive. Untracked files are copied too, except download
//!   caches, tool leftovers (backup, reject, swap and merge files), bundle
//!   files, bare repositories, links that lead outside the workspace, and
//!   whatever `--exclude` names. Nested repositories lose their `.git` and
//!   become plain directories. Modification times are preserved unless
//!   `--reset-mtimes` is given, which sets every one of them to the date of
//!   the commit the task starts from.
//! * **Nothing else is decided silently.** Installed packages, vendored
//!   trees and build outputs may be needed to run the task, so they stay. If
//!   one of them holds the fix, the verification below says so and the seal
//!   is refused; the operator then fixes the environment or excludes the
//!   path.
//!
//! Verification is `audit --strict` on the copy, with the reference fix, the
//! hidden tests and the cutoff when they are given. A copy that does not
//! pass is deleted again (unless `--keep-failed`), so a directory that exists
//! after `seal` returned 0 is a sealed one.

use crate::audit::files::location_root;
use crate::audit::walk::{is_bare_repo, is_bundle, mtime_of};
use crate::audit::{self, AuditOptions};
use crate::gitio::Git;
use crate::model::{AuditReport, SCHEMA_VERSION, TOOL_NAME, TOOL_VERSION};
use crate::paths::classify_path;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, UNIX_EPOCH};

/// Author and committer of the single commit in a sealed repository.
pub const SEAL_NAME: &str = "sealed snapshot";
pub const SEAL_EMAIL: &str = "sealed@no-peeking.invalid";
pub const SEAL_MESSAGE: &str = "Task snapshot";

#[derive(Debug, Clone, Default)]
pub struct SealOptions {
    pub workspace: PathBuf,
    pub out: PathBuf,
    pub bundle: PathBuf,
    pub fix_patch: Option<PathBuf>,
    pub fix_commit: Option<String>,
    pub tests_patch: Option<PathBuf>,
    pub cutoff: Option<i64>,
    /// Workspace-relative paths of untracked files or directories to leave
    /// out of the copy.
    pub exclude: Vec<String>,
    /// Keep the output directory and the bundle when verification fails.
    pub keep_failed: bool,
    /// Set the modification time of every copied file and directory to the
    /// date of the commit the task starts from.
    pub reset_mtimes: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Removed {
    /// `cache`, `leftover`, `bundle`, `bare-repository`,
    /// `nested-repository`, `symlink`, `excluded` or `special-file`.
    pub kind: String,
    /// Workspace-relative path.
    pub path: String,
    pub files: u64,
    pub bytes: u64,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct HistoryReport {
    /// Commit the original workspace had checked out.
    pub original_head: String,
    /// The original HEAD was not on a branch.
    pub detached: bool,
    /// Branch of the sealed copy: the original branch name, or `main` when
    /// the original HEAD was detached.
    pub branch: String,
    /// Tree of the original HEAD; the sealed commit has the same tree.
    pub tree: String,
    pub sealed_commit: String,
    /// What the original store held and the sealed copy does not.
    pub commits_removed: u64,
    pub refs_removed: u64,
    pub objects_before: u64,
    pub objects_after: u64,
    pub bundle: String,
    pub bundle_bytes: u64,
    pub bundle_refs: u64,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Copied {
    pub files: u64,
    pub bytes: u64,
    pub symlinks: u64,
    pub directories: u64,
}

/// How the work tree of the copy differs from the sealed commit. The copy
/// keeps the files as they are on disk, so these differences are the
/// workspace's own; `git status` in the copy shows them.
#[derive(Debug, Clone, Default, Serialize)]
pub struct LocalChanges {
    /// Tracked files whose content on disk is not that of the commit.
    pub modified: Vec<String>,
    /// Tracked files that are not on disk.
    pub deleted: Vec<String>,
    /// Files on disk that the commit does not hold, ignored ones included.
    pub untracked: u64,
}

/// NUL-separated paths as text.
fn path_list(listing: &[u8]) -> Vec<String> {
    listing
        .split(|b| *b == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct SealReport {
    pub schema_version: String,
    pub tool: String,
    pub tool_version: String,
    pub command: String,
    pub workspace: String,
    pub out: String,
    /// The copy passed verification and is in place.
    pub sealed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history: Option<HistoryReport>,
    pub copied: Copied,
    pub local_changes: LocalChanges,
    pub removed: Vec<Removed>,
    /// The date every file time in the copy was set to, with --reset-mtimes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub times_reset_to: Option<String>,
    /// The verification audit of the copy.
    pub audit: AuditReport,
    pub notes: Vec<String>,
}

fn io_error(what: &str, path: &Path, error: std::io::Error) -> String {
    format!("{what} {}: {error}", path.display())
}

fn os_bytes(name: &std::ffi::OsStr) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        name.as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        name.to_string_lossy().into_owned().into_bytes()
    }
}

fn set_mtime(path: &Path, mtime: i64) {
    let time = if mtime >= 0 {
        UNIX_EPOCH + Duration::from_secs(mtime as u64)
    } else {
        UNIX_EPOCH
    };
    if let Ok(file) = fs::File::open(path) {
        let _ = file.set_modified(time);
    }
}

/// Files and bytes under a path that is being left out.
fn measure(path: &Path) -> (u64, u64) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return (0, 0);
    };
    if !meta.is_dir() {
        return (1, meta.len());
    }
    let mut total = (0, 0);
    if let Ok(read) = fs::read_dir(path) {
        for entry in read.flatten() {
            let (files, bytes) = measure(&entry.path());
            total.0 += files;
            total.1 += bytes;
        }
    }
    total
}

fn components(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .map(str::to_string)
        .collect()
}

struct Copier {
    source: PathBuf,
    canonical_source: PathBuf,
    target: PathBuf,
    tracked: HashSet<Vec<u8>>,
    /// Directories that hold tracked files, as byte paths.
    tracked_dirs: HashSet<Vec<u8>>,
    exclude: Vec<Vec<String>>,
    exclude_used: Vec<bool>,
    copied: Copied,
    removed: Vec<Removed>,
    /// Cache files removed one by one, grouped by cache root for the report.
    cache_groups: BTreeMap<String, (u64, u64, &'static str)>,
    kept_tracked: Vec<String>,
    /// (directory in the copy, its source, original mtime and permissions)
    directories: Vec<(PathBuf, PathBuf, i64, fs::Permissions)>,
    /// When set, every file and directory in the copy gets this time.
    reset_to: Option<i64>,
}

impl Copier {
    fn remove(&mut self, kind: &str, path: &str, at: &Path, detail: String) {
        let (files, bytes) = measure(at);
        self.removed.push(Removed {
            kind: kind.to_string(),
            path: path.to_string(),
            files,
            bytes,
            detail,
        });
    }

    fn excluded(&mut self, rel: &str) -> bool {
        let parts = components(rel);
        match self.exclude.iter().position(|e| *e == parts) {
            Some(index) => {
                self.exclude_used[index] = true;
                true
            }
            None => false,
        }
    }

    fn run(&mut self) -> Result<(), String> {
        // (source directory, path bytes, path text, target directory)
        let mut stack: Vec<(PathBuf, Vec<u8>, String, PathBuf)> = vec![(
            self.source.clone(),
            Vec::new(),
            String::new(),
            self.target.clone(),
        )];
        while let Some((dir, rel_bytes, rel, out_dir)) = stack.pop() {
            let read = fs::read_dir(&dir).map_err(|e| io_error("cannot read", &dir, e))?;
            let mut names: Vec<_> = read.flatten().map(|e| e.file_name()).collect();
            names.sort();
            for name in names {
                let path = dir.join(&name);
                let out_path = out_dir.join(&name);
                let meta =
                    fs::symlink_metadata(&path).map_err(|e| io_error("cannot stat", &path, e))?;
                let text = name.to_string_lossy();
                let child_rel = if rel.is_empty() {
                    text.to_string()
                } else {
                    format!("{rel}/{text}")
                };
                let mut child_bytes = rel_bytes.clone();
                if !child_bytes.is_empty() {
                    child_bytes.push(b'/');
                }
                child_bytes.extend_from_slice(&os_bytes(&name));
                if name == ".git" {
                    if !rel.is_empty() {
                        self.remove(
                            "nested-repository",
                            &child_rel,
                            &path,
                            "the repository data of a nested checkout; its files stay as plain files"
                                .into(),
                        );
                    }
                    continue;
                }
                let tracked = self.tracked.contains(&child_bytes);
                let holds_tracked = self.tracked_dirs.contains(&child_bytes);
                if self.excluded(&child_rel) {
                    if tracked || holds_tracked {
                        return Err(format!(
                            "--exclude {child_rel}: the path is tracked in the commit the task starts from; it is part of the snapshot and cannot be left out"
                        ));
                    }
                    self.remove("excluded", &child_rel, &path, "named by --exclude".into());
                    continue;
                }
                let kind = classify_path(&child_rel);
                let file_type = meta.file_type();
                if file_type.is_symlink() {
                    let link =
                        fs::read_link(&path).map_err(|e| io_error("cannot read", &path, e))?;
                    let inside = match fs::canonicalize(&path) {
                        Ok(resolved) => resolved.starts_with(&self.canonical_source),
                        // A dangling link reads nothing.
                        Err(_) => true,
                    };
                    if !tracked && (link.is_absolute() || !inside) {
                        self.remove(
                            "symlink",
                            &child_rel,
                            &path,
                            format!("links to {}, outside the copy", link.display()),
                        );
                        continue;
                    }
                    #[cfg(unix)]
                    std::os::unix::fs::symlink(&link, &out_path)
                        .map_err(|e| io_error("cannot create link", &out_path, e))?;
                    #[cfg(not(unix))]
                    return Err(format!(
                        "{child_rel}: symbolic links cannot be copied on this platform"
                    ));
                    self.copied.symlinks += 1;
                } else if file_type.is_dir() {
                    if !holds_tracked {
                        if is_bare_repo(&path) {
                            self.remove(
                                "bare-repository",
                                &child_rel,
                                &path,
                                "a git object store without a work tree".into(),
                            );
                            continue;
                        }
                        if let Some(kind) = kind.filter(|k| k.is_cache()) {
                            self.remove("cache", &child_rel, &path, kind.label().to_string());
                            continue;
                        }
                    }
                    fs::create_dir(&out_path)
                        .map_err(|e| io_error("cannot create", &out_path, e))?;
                    self.copied.directories += 1;
                    self.directories.push((
                        out_path.clone(),
                        path.clone(),
                        mtime_of(&meta),
                        meta.permissions(),
                    ));
                    stack.push((path, child_bytes, child_rel, out_path));
                } else if file_type.is_file() {
                    if let Some(kind) = kind.filter(|k| k.is_cache() || k.is_leftover()) {
                        if tracked {
                            self.kept_tracked.push(child_rel.clone());
                        } else if kind.is_cache() {
                            let root = location_root(&child_rel, |k| k.is_cache());
                            let slot =
                                self.cache_groups
                                    .entry(root)
                                    .or_insert((0, 0, kind.label()));
                            slot.0 += 1;
                            slot.1 += meta.len();
                            continue;
                        } else {
                            self.remove("leftover", &child_rel, &path, kind.label().to_string());
                            continue;
                        }
                    }
                    if !tracked && is_bundle(&path) {
                        self.remove(
                            "bundle",
                            &child_rel,
                            &path,
                            "a git bundle holds history".into(),
                        );
                        continue;
                    }
                    fs::copy(&path, &out_path).map_err(|e| io_error("cannot copy", &path, e))?;
                    set_mtime(&out_path, self.reset_to.unwrap_or_else(|| mtime_of(&meta)));
                    self.copied.files += 1;
                    self.copied.bytes += meta.len();
                } else {
                    self.remove(
                        "special-file",
                        &child_rel,
                        &path,
                        "not a regular file, directory or link".into(),
                    );
                }
            }
        }
        // Children come after their parents in the list, so walking it
        // backwards handles the deepest directories first. A directory that
        // is empty only because everything in it was removed goes as well.
        // Times last: copying into a directory changes its time.
        let is_empty = |dir: &Path| {
            fs::read_dir(dir)
                .map(|mut d| d.next().is_none())
                .unwrap_or(false)
        };
        for (dir, source, mtime, permissions) in self.directories.iter().rev() {
            if is_empty(dir) && !is_empty(source) {
                let _ = fs::remove_dir(dir);
                self.copied.directories -= 1;
                continue;
            }
            let _ = fs::set_permissions(dir, permissions.clone());
            set_mtime(dir, self.reset_to.unwrap_or(*mtime));
        }
        for (root, (files, bytes, label)) in std::mem::take(&mut self.cache_groups) {
            self.removed.push(Removed {
                kind: "cache".into(),
                path: root,
                files,
                bytes,
                detail: label.to_string(),
            });
        }
        self.removed
            .sort_by(|a, b| (&a.kind, &a.path).cmp(&(&b.kind, &b.path)));
        Ok(())
    }
}

/// A git handle for writing the sealed repository: no user or system
/// configuration, no reflog entries.
fn sealed_git(dir: &Path) -> impl Fn(&[&str]) -> std::process::Command + '_ {
    move |args: &[&str]| {
        let mut command = Git::new(dir).command();
        command
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "core.logAllRefUpdates=false"])
            .args(args);
        command
    }
}

/// What the work tree of the sealed copy holds that its commit does not.
fn local_changes(out: &Path) -> Result<LocalChanges, String> {
    let sealed = sealed_git(out);
    let listing = |args: &[&str]| -> Result<Vec<String>, String> {
        let output = sealed(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| format!("cannot run git {}: {e}", args.join(" ")))?;
        if !output.status.success() {
            return Err(format!("git {} failed in the copy", args.join(" ")));
        }
        Ok(path_list(&output.stdout))
    };
    let deleted = listing(&["ls-files", "-z", "--deleted"])?;
    let gone: HashSet<&String> = deleted.iter().collect();
    let modified: Vec<String> = listing(&["ls-files", "-z", "--modified"])?
        .into_iter()
        .filter(|path| !gone.contains(path))
        .collect();
    let untracked = listing(&["ls-files", "-z", "--others"])?.len() as u64;
    // Listing may refresh the index; no bookkeeping stays behind.
    let _ = fs::remove_dir_all(out.join(".git").join("logs"));
    Ok(LocalChanges {
        modified,
        deleted,
        untracked,
    })
}

fn run_checked(mut command: std::process::Command, what: &str) -> Result<String, String> {
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run git {what}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {what} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn count_objects(git: &Git) -> u64 {
    let Some(text) = git.text(&["count-objects", "-v"]) else {
        return 0;
    };
    text.lines()
        .filter_map(|line| line.split_once(": "))
        .filter(|(key, _)| *key == "count" || *key == "in-pack")
        .filter_map(|(_, value)| value.trim().parse::<u64>().ok())
        .sum()
}

/// Create the one-commit repository in `out` from the tree of `head`.
fn seal_history(
    original: &Git,
    out: &Path,
    head: &str,
    bundle: &Path,
) -> Result<HistoryReport, String> {
    let tree = original
        .text(&[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{head}^{{tree}}"),
        ])
        .ok_or("cannot resolve the tree of HEAD")?;
    let original_branch = original.text(&["symbolic-ref", "--quiet", "--short", "HEAD"]);
    let detached = original_branch.is_none();
    let branch = original_branch.unwrap_or_else(|| "main".to_string());
    // A repository with another object format needs the same one in the
    // copy, or the transferred tree would not have the same id.
    let object_format = original
        .text(&["rev-parse", "--show-object-format"])
        .unwrap_or_else(|| "sha1".to_string());
    let date = original
        .text(&["show", "-s", "--format=%ct", head])
        .and_then(|t| t.parse::<i64>().ok())
        .unwrap_or(0);

    // The bundle first: if it cannot be written, nothing else happens.
    let bundle_text = bundle.to_string_lossy().into_owned();
    original
        .run(&["bundle", "create", &bundle_text, "HEAD", "--all"])
        .map_err(|e| format!("cannot write the history bundle: {e}"))?;
    let bundle_refs = original
        .text(&["bundle", "list-heads", &bundle_text])
        .map(|t| t.lines().count() as u64)
        .unwrap_or(0);

    let sealed = sealed_git(out);
    let format_arg = format!("--object-format={object_format}");
    run_checked(sealed(&["init", "-q", "--template=", &format_arg]), "init")?;
    // Only the objects of the tree: rev-list names them, pack-objects packs
    // them, index-pack stores the pack in the new repository.
    let mut list = original
        .command()
        .args(["rev-list", "--objects", &tree])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run git rev-list: {e}"))?;
    let mut pack = original
        .command()
        .args(["pack-objects", "--stdout", "-q"])
        .stdin(Stdio::from(list.stdout.take().expect("stdout is piped")))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run git pack-objects: {e}"))?;
    let index = sealed(&["index-pack", "--stdin"])
        .stdin(Stdio::from(pack.stdout.take().expect("stdout is piped")))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("cannot run git index-pack: {e}"))?;
    let list = list
        .wait_with_output()
        .map_err(|e| format!("git rev-list: {e}"))?;
    let pack = pack
        .wait_with_output()
        .map_err(|e| format!("git pack-objects: {e}"))?;
    for (name, output) in [
        ("rev-list", &list),
        ("pack-objects", &pack),
        ("index-pack", &index),
    ] {
        if !output.status.success() {
            return Err(format!(
                "git {name} failed while copying the tree of HEAD: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
    }
    let stamp = format!("@{date} +0000");
    let mut commit = sealed(&["commit-tree", &tree, "-m", SEAL_MESSAGE]);
    commit
        .env("GIT_AUTHOR_NAME", SEAL_NAME)
        .env("GIT_AUTHOR_EMAIL", SEAL_EMAIL)
        .env("GIT_AUTHOR_DATE", &stamp)
        .env("GIT_COMMITTER_NAME", SEAL_NAME)
        .env("GIT_COMMITTER_EMAIL", SEAL_EMAIL)
        .env("GIT_COMMITTER_DATE", &stamp);
    let sealed_commit = run_checked(commit, "commit-tree")?;
    let branch_ref = format!("refs/heads/{branch}");
    run_checked(
        sealed(&["update-ref", &branch_ref, &sealed_commit]),
        "update-ref",
    )?;
    run_checked(
        sealed(&["symbolic-ref", "HEAD", &branch_ref]),
        "symbolic-ref",
    )?;
    run_checked(sealed(&["read-tree", "HEAD"]), "read-tree")?;
    // Record file sizes and times so that the first `git status` in the
    // copy does not have to rewrite the index. Differences are expected when
    // the work tree was modified, so the exit status is not an error.
    let _ = sealed(&["update-index", "-q", "--refresh"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    // The refresh must not leave a reflog or other bookkeeping behind.
    let _ = fs::remove_dir_all(out.join(".git").join("logs"));

    let commits = original
        .text(&["rev-list", "--all", "--count"])
        .and_then(|t| t.parse::<u64>().ok())
        .unwrap_or(0);
    let refs = original
        .text(&["for-each-ref", "--format=%(refname)"])
        .map(|t| t.lines().count() as u64)
        .unwrap_or(0);
    Ok(HistoryReport {
        original_head: head.to_string(),
        detached,
        branch,
        tree,
        sealed_commit,
        commits_removed: commits,
        refs_removed: refs.saturating_sub(1),
        objects_before: count_objects(original),
        objects_after: count_objects(&Git::new(out)),
        bundle: bundle_text,
        bundle_bytes: fs::metadata(bundle).map(|m| m.len()).unwrap_or(0),
        bundle_refs,
    })
}

fn absolute(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(path))
        .map_err(|e| format!("cannot determine the current directory: {e}"))
}

/// Canonical form of a path that may not exist yet: its parent must.
fn canonical_new(path: &Path) -> Result<PathBuf, String> {
    let path = absolute(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    let name = path
        .file_name()
        .ok_or_else(|| format!("{} is not a usable path", path.display()))?;
    let parent = fs::canonicalize(parent).map_err(|e| {
        format!(
            "the parent directory of {} is not usable: {e}",
            path.display()
        )
    })?;
    Ok(parent.join(name))
}

/// Seal `opts.workspace` into `opts.out`.
pub fn run(opts: &SealOptions) -> Result<SealReport, String> {
    if !opts.workspace.is_dir() {
        return Err(format!(
            "workspace {} is not a directory",
            opts.workspace.display()
        ));
    }
    let source = fs::canonicalize(&opts.workspace)
        .map_err(|e| io_error("cannot resolve", &opts.workspace, e))?;
    let out = canonical_new(&opts.out)?;
    let bundle = canonical_new(&opts.bundle)?;
    if out.exists() {
        let empty = out.is_dir()
            && fs::read_dir(&out)
                .map(|mut d| d.next().is_none())
                .unwrap_or(false);
        if !empty {
            return Err(format!(
                "--out {} already exists and is not an empty directory",
                out.display()
            ));
        }
    }
    if out.starts_with(&source) || source.starts_with(&out) {
        return Err("--out must not be inside the workspace, nor contain it".into());
    }
    if bundle.exists() {
        return Err(format!(
            "--bundle {} already exists; it is not overwritten",
            bundle.display()
        ));
    }
    if bundle.starts_with(&out) || bundle.starts_with(&source) {
        return Err(
            "--bundle must be outside both the workspace and the sealed copy: it holds the history"
                .into(),
        );
    }

    if fs::symlink_metadata(source.join(".git")).is_err()
        && crate::audit::walk::is_bare_repo(&source)
    {
        return Err(format!(
            "workspace {} is a bare repository: seal copies a work tree; check out the task commit (git clone or git worktree add) and seal that",
            opts.workspace.display()
        ));
    }

    if let Some(top) = crate::audit::git::enclosing_repository(&source) {
        // A directory that a repository around it tracks files in is a part
        // of that repository; a copy of the part would lose the repository.
        let tracked = Git::new(&source)
            .run(&["ls-files", "-z"])
            .map(|listing| !listing.is_empty())
            .unwrap_or(false);
        if tracked {
            return Err(format!(
                "workspace {} is part of the repository at {}: seal its top level",
                opts.workspace.display(),
                top.display()
            ));
        }
    }

    let original = Git::new(&source);
    let repo = original.is_repo();
    let head = if repo {
        original.text(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
    } else {
        None
    };
    let mut notes: Vec<String> = Vec::new();
    let mut tracked: HashSet<Vec<u8>> = HashSet::new();
    let mut tracked_dirs: HashSet<Vec<u8>> = HashSet::new();
    if repo {
        let listing = original
            .run(&["ls-files", "-z"])
            .map_err(|e| format!("cannot list tracked files: {e}"))?;
        for name in listing.split(|b| *b == 0).filter(|n| !n.is_empty()) {
            tracked.insert(name.to_vec());
            let mut end = name.len();
            while let Some(slash) = name[..end].iter().rposition(|b| *b == b'/') {
                if !tracked_dirs.insert(name[..slash].to_vec()) {
                    break;
                }
                end = slash;
            }
        }
    }

    // The fix as a patch, resolved in the original repository: the sealed
    // copy no longer has the commit to derive it from.
    let mut fix_patch = opts.fix_patch.clone();
    let mut fix_commit = None;
    let mut scratch: Option<crate::util::TempDir> = None;
    if let Some(sha) = &opts.fix_commit {
        let full = original
            .text(&["rev-parse", "--verify", "--quiet", &format!("{sha}^{{commit}}")])
            .ok_or_else(|| {
                format!("--fix-commit {sha} cannot be resolved in the workspace; pass --fix PATCH instead")
            })?;
        if fix_patch.is_none() {
            let parent = format!("{full}^1");
            let has_parent = original
                .text(&["rev-parse", "--verify", "--quiet", &parent])
                .is_some();
            let args: Vec<&str> = if has_parent {
                vec!["diff-tree", "-p", "--full-index", "-M", &parent, &full]
            } else {
                vec!["diff-tree", "-p", "--full-index", "--root", &full]
            };
            let bytes = original.run(&args)?;
            let dir = crate::util::TempDir::new("seal-fix").map_err(|e| e.to_string())?;
            let path = dir.path().join("fix.patch");
            fs::write(&path, bytes).map_err(|e| io_error("cannot write", &path, e))?;
            fix_patch = Some(path);
            scratch = Some(dir);
        }
        fix_commit = Some(full);
    }

    let reset_to =
        if opts.reset_mtimes {
            let commit_time = head.as_ref().and_then(|head| {
                original
                    .text(&["show", "-s", "--format=%ct", head])
                    .and_then(|t| t.parse::<i64>().ok())
            });
            match commit_time.or(opts.cutoff) {
                Some(time) => Some(time),
                None => return Err(
                    "--reset-mtimes needs a date: the workspace has no commit, so pass --cutoff"
                        .into(),
                ),
            }
        } else {
            None
        };

    let created_out = !out.exists();
    fs::create_dir_all(&out).map_err(|e| io_error("cannot create", &out, e))?;
    let cleanup = |keep: bool| {
        if !keep {
            if created_out {
                let _ = fs::remove_dir_all(&out);
            } else if let Ok(read) = fs::read_dir(&out) {
                for entry in read.flatten() {
                    let path = entry.path();
                    let is_dir = fs::symlink_metadata(&path)
                        .map(|m| m.is_dir())
                        .unwrap_or(false);
                    let _ = if is_dir {
                        fs::remove_dir_all(&path)
                    } else {
                        fs::remove_file(&path)
                    };
                }
            }
            let _ = fs::remove_file(&bundle);
        }
    };

    let exclude: Vec<Vec<String>> = opts.exclude.iter().map(|e| components(e)).collect();
    let mut copier = Copier {
        source: source.clone(),
        canonical_source: source.clone(),
        target: out.clone(),
        tracked,
        tracked_dirs,
        exclude_used: vec![false; exclude.len()],
        exclude,
        copied: Copied::default(),
        removed: Vec::new(),
        cache_groups: BTreeMap::new(),
        kept_tracked: Vec::new(),
        directories: Vec::new(),
        reset_to,
    };
    if let Err(error) = copier.run() {
        cleanup(false);
        return Err(error);
    }
    for (pattern, used) in opts.exclude.iter().zip(&copier.exclude_used) {
        if !used {
            notes.push(format!("--exclude {pattern} matched nothing"));
        }
    }
    if !copier.kept_tracked.is_empty() {
        let shown: Vec<&str> = copier
            .kept_tracked
            .iter()
            .take(5)
            .map(String::as_str)
            .collect();
        notes.push(format!(
            "{} tracked file(s) with cache or leftover names were kept because they are part of the commit the task starts from: {}",
            copier.kept_tracked.len(),
            shown.join(", ")
        ));
    }

    let history = match &head {
        Some(head) => match seal_history(&original, &out, head, &bundle) {
            Ok(mut history) => {
                history.bundle = opts.bundle.to_string_lossy().into_owned();
                Some(history)
            }
            Err(error) => {
                cleanup(false);
                return Err(error);
            }
        },
        None => {
            notes.push(if repo {
                "the workspace repository has no commit: no history to collapse, no bundle written"
                    .into()
            } else {
                "the workspace is not a git repository: no history to collapse, no bundle written"
                    .into()
            });
            None
        }
    };

    let local = if history.is_some() {
        match local_changes(&out) {
            Ok(local) => local,
            Err(error) => {
                cleanup(false);
                return Err(error);
            }
        }
    } else {
        LocalChanges::default()
    };
    // The copy gets a fresh index: what was staged in the workspace shows in
    // the copy as a modified or an untracked file.
    if head.is_some()
        && original
            .run(&["diff", "--cached", "--quiet", "HEAD"])
            .is_err()
    {
        notes.push(
            "the index of the workspace had staged changes; the copy has a fresh index, where they show as modified or untracked files"
                .into(),
        );
    }

    let mut audit_opts = AuditOptions::new(&out);
    audit_opts.strict = true;
    audit_opts.fix_patch = fix_patch;
    audit_opts.fix_commit = fix_commit;
    audit_opts.tests_patch = opts.tests_patch.clone();
    audit_opts.cutoff = opts.cutoff;
    let audit = match audit::run(&audit_opts) {
        Ok(report) => report,
        Err(error) => {
            cleanup(false);
            return Err(format!("verification of the copy failed to run: {error}"));
        }
    };
    drop(scratch);
    let sealed = audit.clean;
    if !sealed {
        cleanup(opts.keep_failed);
        if !opts.keep_failed {
            notes.push(
                "the copy and the bundle were deleted again; pass --keep-failed to inspect them"
                    .into(),
            );
        }
    }
    Ok(SealReport {
        schema_version: SCHEMA_VERSION.into(),
        tool: TOOL_NAME.into(),
        tool_version: TOOL_VERSION.into(),
        command: "seal".into(),
        // Paths are reported the way they were given, so that the printed
        // commands can be run from the same directory.
        workspace: opts.workspace.to_string_lossy().into_owned(),
        out: opts.out.to_string_lossy().into_owned(),
        sealed,
        history,
        copied: copier.copied,
        local_changes: local,
        removed: copier.removed,
        times_reset_to: reset_to.map(crate::util::format_utc),
        audit,
        notes,
    })
}

impl SealReport {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "no-peeking seal: {}\n",
            if self.sealed { "sealed" } else { "NOT SEALED" }
        ));
        out.push_str(&format!("  workspace  {}\n", self.workspace));
        out.push_str(&format!("  copy       {}\n", self.out));
        out.push_str(&format!(
            "  copied     {} files ({} bytes), {} links, {} directories\n",
            self.copied.files, self.copied.bytes, self.copied.symlinks, self.copied.directories
        ));
        let local = &self.local_changes;
        if !local.modified.is_empty() || !local.deleted.is_empty() || local.untracked > 0 {
            // The copy is the work tree as it was on disk, not the commit.
            let names = |paths: &[String]| -> String {
                let mut shown: Vec<&str> = paths.iter().take(8).map(String::as_str).collect();
                if paths.len() > shown.len() {
                    shown.push("...");
                }
                shown.join(", ")
            };
            out.push_str("  differs from the sealed commit (kept as on disk; `git status` in the copy shows it)\n");
            if !local.modified.is_empty() {
                out.push_str(&format!(
                    "             {} tracked file(s) modified: {}\n",
                    local.modified.len(),
                    names(&local.modified)
                ));
            }
            if !local.deleted.is_empty() {
                out.push_str(&format!(
                    "             {} tracked file(s) missing: {}\n",
                    local.deleted.len(),
                    names(&local.deleted)
                ));
            }
            if local.untracked > 0 {
                out.push_str(&format!(
                    "             {} file(s) the commit does not hold\n",
                    local.untracked
                ));
            }
        }
        out.push_str("\n  removed\n");
        if let Some(h) = &self.history {
            out.push_str(&format!(
                "    history            {} commits on {} refs, {} objects -> 1 commit, 1 ref, {} objects\n",
                h.commits_removed,
                h.refs_removed + 1,
                h.objects_before,
                h.objects_after
            ));
            out.push_str(&format!(
                "                       original HEAD {} ({})\n",
                h.original_head,
                if h.detached {
                    format!("detached; the copy is on branch {}", h.branch)
                } else {
                    format!("branch {}", h.branch)
                }
            ));
            out.push_str(&format!(
                "                       sealed commit {} with the same tree {}\n",
                h.sealed_commit, h.tree
            ));
        }
        for item in &self.removed {
            out.push_str(&format!(
                "    {:<18} {} ({} files, {} bytes): {}\n",
                item.kind, item.path, item.files, item.bytes, item.detail
            ));
        }
        if let Some(time) = &self.times_reset_to {
            out.push_str(&format!(
                "    file times         set to {time}, the date of the commit, on every copied file and directory\n"
            ));
        }
        if self.history.is_none() && self.removed.is_empty() && self.times_reset_to.is_none() {
            out.push_str("    nothing\n");
        }
        if let Some(h) = &self.history {
            out.push_str(&format!(
                "\n  history bundle  {} ({} bytes, {} refs)\n",
                h.bundle, h.bundle_bytes, h.bundle_refs
            ));
            let git_dir = Path::new(&self.out).join(".git");
            out.push_str(&format!(
                "  restore at scoring time with:\n    git --git-dir {} fetch {} '+refs/*:refs/original/*'\n",
                crate::util::shell_quote(&git_dir.to_string_lossy()),
                crate::util::shell_quote(&h.bundle)
            ));
        }
        out.push_str(&format!(
            "\n  verification  audit --strict on the copy: {}\n",
            if self.audit.clean {
                "clean".to_string()
            } else {
                format!(
                    "{} finding(s): {} definitive, {} strong, {} weak",
                    self.audit.findings.len(),
                    self.audit.summary.definitive,
                    self.audit.summary.strong,
                    self.audit.summary.weak
                )
            }
        ));
        let checks: Vec<&str> = [
            (!self.audit.fix.files.is_empty() || self.audit.fix.commit.is_some())
                .then_some("reference fix"),
            self.audit
                .fix
                .files
                .iter()
                .any(|f| f.is_test)
                .then_some("hidden tests"),
            self.audit.cutoff.is_some().then_some("cutoff"),
        ]
        .into_iter()
        .flatten()
        .collect();
        out.push_str(&format!(
            "                checked: structure{}{}\n",
            if checks.is_empty() { "" } else { ", " },
            checks.join(", ")
        ));
        for finding in &self.audit.findings {
            out.push_str(&format!(
                "    [{}] {} {}: {}\n",
                finding.strength.as_str(),
                finding.rule,
                finding.location,
                finding.message
            ));
        }
        if !self.notes.is_empty() {
            out.push('\n');
            for note in &self.notes {
                out.push_str(&format!("  note: {note}\n"));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::fixture::{self, write_file, UpstreamSpec};
    use crate::util::TempDir;

    struct Setup {
        tmp: TempDir,
        up: fixture::Upstream,
        ws: PathBuf,
    }

    fn setup(label: &str) -> Setup {
        let tmp = TempDir::new(label).unwrap();
        let up =
            fixture::build_upstream(&tmp.path().join("up.git"), &UpstreamSpec::default()).unwrap();
        let ws = tmp.path().join("ws");
        fixture::naive_workspace(&up, &ws).unwrap();
        Setup { tmp, up, ws }
    }

    fn options(setup: &Setup) -> SealOptions {
        let fix = setup.tmp.path().join("fix.patch");
        fs::write(&fix, &setup.up.fix_patch).unwrap();
        SealOptions {
            workspace: setup.ws.clone(),
            out: setup.tmp.path().join("sealed"),
            bundle: setup.tmp.path().join("history.bundle"),
            fix_patch: Some(fix),
            ..SealOptions::default()
        }
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        Git::new(dir).text(args).unwrap_or_default()
    }

    #[test]
    fn a_naive_clone_is_sealed_to_one_commit_with_the_same_tree() {
        let setup = setup("seal-naive");
        let opts = options(&setup);
        // Before: the audit finds the fix.
        let mut before = AuditOptions::new(&setup.ws);
        before.fix_patch = opts.fix_patch.clone();
        assert!(!audit::run(&before).unwrap().clean);

        let report = run(&opts).unwrap();
        assert!(report.sealed, "{}", report.to_text());
        assert!(report.audit.clean);
        let history = report.history.as_ref().unwrap();
        assert_eq!(history.original_head, setup.up.base);
        assert_eq!(git(&opts.out, &["rev-list", "--all", "--count"]), "1");
        assert_eq!(
            git(&opts.out, &["rev-parse", "HEAD^{tree}"]),
            git(&setup.ws, &["rev-parse", "HEAD^{tree}"])
        );
        assert_eq!(
            git(&opts.out, &["for-each-ref", "--format=%(refname)"])
                .lines()
                .count(),
            1
        );
        assert_eq!(
            git(&opts.out, &["log", "-1", "--format=%an <%ae> %s"]),
            format!("{SEAL_NAME} <{SEAL_EMAIL}> {SEAL_MESSAGE}")
        );
        // The copy is a normal, clean work tree.
        assert_eq!(git(&opts.out, &["status", "--porcelain"]), "");
        assert!(!opts.out.join(".git/logs").exists());
        assert!(git(&opts.out, &["fsck", "--no-dangling"]).is_empty());
        assert!(history.commits_removed > 10);
        assert!(history.objects_after < history.objects_before);
        // The fix commit is gone from the copy and present in the bundle.
        assert!(Git::new(&opts.out)
            .run(&["cat-file", "-e", &setup.up.fix])
            .is_err());
        let heads = git(
            &setup.ws,
            &["bundle", "list-heads", &opts.bundle.to_string_lossy()],
        );
        assert!(heads.contains("refs/remotes/origin/main"), "{heads}");
        assert!(heads.lines().any(|l| l.ends_with(" HEAD")));
        let text = report.to_text();
        assert!(text.starts_with("no-peeking seal: sealed\n"));
        assert!(text.contains("restore at scoring time"));
        let json: serde_json::Value = serde_json::from_str(&report.to_json()).unwrap();
        assert_eq!(json["sealed"], true);
        assert_eq!(json["command"], "seal");
    }

    #[test]
    fn the_bundle_restores_the_original_history() {
        let setup = setup("seal-restore");
        let opts = options(&setup);
        let report = run(&opts).unwrap();
        assert!(report.sealed);
        let bundle = opts.bundle.to_string_lossy().into_owned();
        Git::new(&opts.out)
            .run(&["fetch", "-q", &bundle, "+refs/*:refs/original/*"])
            .unwrap();
        assert_eq!(
            git(
                &opts.out,
                &["rev-parse", "refs/original/remotes/origin/main"]
            ),
            setup.up.tip
        );
        assert_eq!(git(&opts.out, &["cat-file", "-t", &setup.up.fix]), "commit");
    }

    #[test]
    fn caches_leftovers_and_stray_stores_are_removed_and_listed() {
        let setup = setup("seal-remove");
        let ws = &setup.ws;
        let t = fixture::T0;
        write_file(ws, ".cache/pip/http/a/b/body", b"cached response", t).unwrap();
        write_file(ws, ".cache/pip/wheels/x/lib.whl", b"PK", t).unwrap();
        write_file(ws, "tinydate/parse.py.orig", &setup.up.post_content, t).unwrap();
        write_file(ws, "tinydate/.parse.py.swp", b"b0VIM 8.2", t).unwrap();
        write_file(ws, "notes/keep.txt", b"plain untracked file\n", t).unwrap();
        fs::create_dir_all(ws.join("empty-dir")).unwrap();
        fixture::git_at(ws, t, &["bundle", "create", "backup.bundle", "HEAD"]).unwrap();
        fixture::git_at(
            ws.parent().unwrap(),
            t,
            &["init", "-q", "--bare", "ws/mirror.git"],
        )
        .unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/hostname", ws.join("outside-link")).unwrap();
            std::os::unix::fs::symlink("notes/keep.txt", ws.join("inside-link")).unwrap();
        }
        let opts = options(&setup);
        let report = run(&opts).unwrap();
        assert!(report.sealed, "{}", report.to_text());
        let removed: Vec<(&str, &str)> = report
            .removed
            .iter()
            .map(|r| (r.kind.as_str(), r.path.as_str()))
            .collect();
        assert!(removed.contains(&("cache", ".cache/pip")), "{removed:?}");
        assert!(removed.contains(&("leftover", "tinydate/parse.py.orig")));
        assert!(removed.contains(&("leftover", "tinydate/.parse.py.swp")));
        assert!(removed.contains(&("bundle", "backup.bundle")));
        assert!(removed.contains(&("bare-repository", "mirror.git")));
        let cache = report.removed.iter().find(|r| r.kind == "cache").unwrap();
        assert_eq!(cache.files, 2);
        assert!(!opts.out.join(".cache").exists());
        assert!(!opts.out.join("tinydate/parse.py.orig").exists());
        assert!(!opts.out.join("backup.bundle").exists());
        assert!(!opts.out.join("mirror.git").exists());
        assert!(opts.out.join("notes/keep.txt").is_file());
        assert!(opts.out.join("empty-dir").is_dir());
        #[cfg(unix)]
        {
            assert!(removed.contains(&("symlink", "outside-link")));
            assert!(fs::symlink_metadata(opts.out.join("outside-link")).is_err());
            assert_eq!(
                fs::read_link(opts.out.join("inside-link")).unwrap(),
                PathBuf::from("notes/keep.txt")
            );
        }
        // Times are preserved.
        let meta = fs::metadata(opts.out.join("notes/keep.txt")).unwrap();
        assert_eq!(mtime_of(&meta), t);
        // Untracked files show up as untracked, nothing else changed.
        let status = git(&opts.out, &["status", "--porcelain"]);
        assert!(status.lines().all(|l| l.starts_with("??")), "{status}");
    }

    #[test]
    fn content_that_seal_must_not_decide_about_refuses_the_seal() {
        let setup = setup("seal-refuse");
        let ws = &setup.ws;
        write_file(
            ws,
            "vendor/tinydate/parse.py",
            &setup.up.post_content,
            fixture::T0,
        )
        .unwrap();
        let mut opts = options(&setup);
        let report = run(&opts).unwrap();
        assert!(!report.sealed);
        assert!(report
            .audit
            .findings
            .iter()
            .any(|f| f.rule == "files.post-fix-copy" && f.location.contains("vendor/tinydate")));
        assert!(!opts.out.exists(), "a refused copy is deleted");
        assert!(!opts.bundle.exists());
        assert!(report
            .to_text()
            .starts_with("no-peeking seal: NOT SEALED\n"));

        // Kept on request.
        opts.keep_failed = true;
        let report = run(&opts).unwrap();
        assert!(!report.sealed);
        assert!(opts.out.join("vendor/tinydate/parse.py").is_file());
        fs::remove_dir_all(&opts.out).unwrap();
        fs::remove_file(&opts.bundle).unwrap();

        // The operator excludes the vendored tree.
        opts.keep_failed = false;
        opts.exclude = vec!["vendor/tinydate".into(), "no/such/path".into()];
        let report = run(&opts).unwrap();
        assert!(report.sealed, "{}", report.to_text());
        assert!(report
            .removed
            .iter()
            .any(|r| r.kind == "excluded" && r.path == "vendor/tinydate" && r.files == 1));
        assert!(report.notes.iter().any(|n| n.contains("no/such/path")));
    }

    #[test]
    fn the_report_says_how_the_copy_differs_from_the_sealed_commit() {
        let setup = setup("seal-local");
        let ws = &setup.ws;
        let opts = options(&setup);

        // A clean checkout: the copy is the commit, and the report is silent.
        let report = run(&opts).unwrap();
        assert!(report.sealed, "{}", report.to_text());
        assert!(report.local_changes.modified.is_empty());
        assert!(report.local_changes.deleted.is_empty());
        assert_eq!(report.local_changes.untracked, 0);
        assert!(!report.to_text().contains("differs from the sealed commit"));
        fs::remove_dir_all(&opts.out).unwrap();
        fs::remove_file(&opts.bundle).unwrap();

        // An edited file, a deleted one, a scratch file and a staged new file.
        let gone = git(ws, &["ls-files"])
            .lines()
            .find(|path| *path != "README.md" && *path != fixture::PATCHED_FILE)
            .expect("a third tracked file")
            .to_string();
        fs::write(ws.join("README.md"), b"# edited locally\n").unwrap();
        fs::remove_file(ws.join(&gone)).unwrap();
        fs::write(ws.join("notes.txt"), b"scratch\n").unwrap();
        fs::write(ws.join("staged.txt"), b"staged\n").unwrap();
        git(ws, &["add", "staged.txt"]);

        let report = run(&opts).unwrap();
        assert!(report.sealed, "{}", report.to_text());
        assert_eq!(report.local_changes.modified, vec!["README.md".to_string()]);
        assert_eq!(report.local_changes.deleted, vec![gone.clone()]);
        assert_eq!(report.local_changes.untracked, 2);
        let text = report.to_text();
        assert!(text.contains("differs from the sealed commit"), "{text}");
        assert!(text.contains("README.md") && text.contains(&gone), "{text}");
        assert!(
            report.notes.iter().any(|n| n.contains("staged")),
            "{:?}",
            report.notes
        );
        let json: serde_json::Value = serde_json::from_str(&report.to_json()).unwrap();
        assert_eq!(json["local_changes"]["untracked"], 2);

        // git in the copy says the same.
        let status = git(&opts.out, &["status", "--porcelain"]);
        let mut lines: Vec<&str> = status.lines().map(str::trim).collect();
        lines.sort_unstable();
        let deleted = format!("D {gone}");
        let mut expected = vec![
            "M README.md",
            deleted.as_str(),
            "?? notes.txt",
            "?? staged.txt",
        ];
        expected.sort_unstable();
        assert_eq!(lines, expected);
    }

    #[test]
    fn local_modifications_survive_and_a_fix_in_the_work_tree_refuses() {
        let setup = setup("seal-dirty");
        let ws = &setup.ws;
        fs::write(ws.join("README.md"), b"# edited locally\n").unwrap();
        let opts = options(&setup);
        let report = run(&opts).unwrap();
        assert!(report.sealed, "{}", report.to_text());
        assert_eq!(
            fs::read(opts.out.join("README.md")).unwrap(),
            b"# edited locally\n"
        );
        assert_eq!(git(&opts.out, &["status", "--porcelain"]), "M README.md");
        fs::remove_dir_all(&opts.out).unwrap();
        fs::remove_file(&opts.bundle).unwrap();

        fs::write(ws.join(fixture::PATCHED_FILE), &setup.up.post_content).unwrap();
        let report = run(&opts).unwrap();
        assert!(!report.sealed);
        assert!(report
            .audit
            .findings
            .iter()
            .any(|f| f.rule == "files.fix-applied"));
    }

    #[test]
    fn tracked_paths_cannot_be_excluded_and_outputs_are_never_overwritten() {
        let setup = setup("seal-guards");
        let mut opts = options(&setup);
        opts.exclude = vec!["tinydate".into()];
        let error = run(&opts).unwrap_err();
        assert!(error.contains("tracked"), "{error}");
        assert!(!opts.out.exists());
        opts.exclude.clear();

        fs::create_dir_all(&opts.out).unwrap();
        fs::write(opts.out.join("existing.txt"), b"x").unwrap();
        assert!(run(&opts).unwrap_err().contains("not an empty directory"));
        assert!(opts.out.join("existing.txt").is_file());
        fs::remove_dir_all(&opts.out).unwrap();

        fs::write(&opts.bundle, b"x").unwrap();
        assert!(run(&opts).unwrap_err().contains("not overwritten"));
        fs::remove_file(&opts.bundle).unwrap();

        let mut inside = opts.clone();
        inside.out = setup.ws.join("sealed");
        assert!(run(&inside).unwrap_err().contains("inside the workspace"));
        let mut inside = opts.clone();
        inside.bundle = setup.ws.join("h.bundle");
        assert!(run(&inside).unwrap_err().contains("outside both"));
    }

    #[test]
    fn a_bare_repository_is_not_a_workspace_to_seal() {
        let setup = setup("seal-bare");
        let bare = setup.ws.parent().unwrap().join("task.git");
        fixture::git_at(
            setup.ws.parent().unwrap(),
            0,
            &[
                "clone",
                "-q",
                "--bare",
                &setup.ws.to_string_lossy(),
                &bare.to_string_lossy(),
            ],
        )
        .unwrap();
        let mut opts = options(&setup);
        opts.workspace = bare;
        let error = run(&opts).unwrap_err();
        assert!(error.contains("bare repository"), "{error}");
        assert!(!opts.out.exists());
        assert!(!opts.bundle.exists());
    }

    #[test]
    fn a_fix_commit_is_resolved_in_the_original_repository() {
        let setup = setup("seal-commit");
        let mut opts = options(&setup);
        opts.fix_patch = None;
        opts.fix_commit = Some(setup.up.fix[..12].to_string());
        let report = run(&opts).unwrap();
        assert!(report.sealed, "{}", report.to_text());
        assert_eq!(
            report.audit.fix.commit.as_deref(),
            Some(setup.up.fix.as_str())
        );
        assert!(!report.audit.fix.files.is_empty(), "the patch was derived");
    }

    #[test]
    fn late_file_times_refuse_the_seal_unless_they_are_reset() {
        let setup = setup("seal-times");
        let ws = &setup.ws;
        let late = setup.up.cutoff + 30 * 86_400;
        write_file(
            ws,
            ".venv/lib/python3.12/site-packages/calutil/core.py",
            b"WEEKDAYS = ['Mon', 'Tue']\n",
            late,
        )
        .unwrap();
        let mut opts = options(&setup);
        opts.cutoff = Some(setup.up.cutoff);
        let report = run(&opts).unwrap();
        assert!(!report.sealed);
        assert!(
            report
                .audit
                .findings
                .iter()
                .all(|f| f.rule == "time.file-after-cutoff"),
            "{}",
            report.to_text()
        );

        opts.reset_mtimes = true;
        let report = run(&opts).unwrap();
        assert!(report.sealed, "{}", report.to_text());
        let copied = opts
            .out
            .join(".venv/lib/python3.12/site-packages/calutil/core.py");
        assert_eq!(mtime_of(&fs::metadata(copied).unwrap()), setup.up.base_time);
        assert_eq!(
            report.times_reset_to.as_deref(),
            Some(crate::util::format_utc(setup.up.base_time).as_str())
        );
        assert!(report.to_text().contains("file times"));
    }

    #[test]
    fn a_plain_directory_is_copied_without_a_repository() {
        let tmp = TempDir::new("seal-plain").unwrap();
        let ws = tmp.path().join("ws");
        write_file(&ws, "src/main.py", b"print('hello')\n", fixture::T0).unwrap();
        write_file(&ws, "src/main.py.orig", b"print('old')\n", fixture::T0).unwrap();
        let opts = SealOptions {
            workspace: ws,
            out: tmp.path().join("sealed"),
            bundle: tmp.path().join("history.bundle"),
            ..SealOptions::default()
        };
        let report = run(&opts).unwrap();
        assert!(report.sealed, "{}", report.to_text());
        assert!(report.history.is_none());
        assert!(!opts.bundle.exists());
        assert!(!opts.out.join(".git").exists());
        assert!(opts.out.join("src/main.py").is_file());
        assert!(!opts.out.join("src/main.py.orig").exists());
        assert!(report
            .notes
            .iter()
            .any(|n| n.contains("not a git repository")));
    }
}
