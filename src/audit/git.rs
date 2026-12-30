//! The git channel: is the fix present in, or reachable through, any object
//! store in the workspace?
//!
//! The audit of one store is a set difference followed by two proofs.
//!
//! 1. `git rev-list --objects HEAD` gives the baseline: everything the
//!    checked-out commit legitimately carries.
//! 2. `git cat-file --batch-all-objects --batch-check` lists every object that
//!    physically exists (loose, packed, alternates), reachable or not. What is
//!    in the inventory but not in the baseline is "foreign".
//! 3. Identity proof: an inventory id equal to the fix commit or to the id of
//!    a post-fix file is definitive, wherever the object sits.
//! 4. Content proof: every foreign blob is streamed once through
//!    `git cat-file --batch` and compared with the fix signature.
//!
//! Only when something was found are four more walks run to say *how* the
//! object is reachable: refs, reflogs, pseudo-refs such as FETCH_HEAD and
//! ORIG_HEAD, the index, or not at all. Bundle files are unpacked into a
//! scratch store and audited with the same code.

use super::{Ctx, Sink};
use crate::fix::FileMatch;
use crate::gitio::{Git, Oid};
use crate::model::{Channel, Evidence, Finding, Strength};
use crate::util::{format_utc, rel_display, shell_quote, TempDir};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Files in the git directory that name commits without being refs.
pub const PSEUDO_REFS: &[&str] = &[
    "FETCH_HEAD",
    "ORIG_HEAD",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "BISECT_HEAD",
    "AUTO_MERGE",
];

/// Post-fix files shorter than this are not used as identity targets: an
/// empty `__init__.py` has the same id in every repository.
const MIN_TARGET_BYTES: usize = 32;

#[derive(Debug, Default)]
pub struct Discovery {
    /// Directories that contain a `.git` entry (directory or file).
    pub repos: Vec<PathBuf>,
    /// Git directories of submodules kept under `.git/modules`.
    pub module_dirs: Vec<PathBuf>,
    pub bundles: Vec<PathBuf>,
}

fn is_bundle(path: &Path) -> bool {
    use std::io::Read;
    if path.extension().and_then(|e| e.to_str()) != Some("bundle") {
        return false;
    }
    let mut head = [0u8; 16];
    match std::fs::File::open(path).and_then(|mut f| f.read(&mut head)) {
        Ok(n) => {
            head[..n].starts_with(b"# v2 git bundle") || head[..n].starts_with(b"# v3 git bundle")
        }
        Err(_) => false,
    }
}

fn find_modules(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if path.join("HEAD").is_file() && path.join("objects").is_dir() {
            out.push(path.clone());
            find_modules(&path.join("modules"), out);
        } else {
            find_modules(&path, out);
        }
    }
}

/// Find every repository, submodule store and bundle file under `root`.
/// Symbolic links are not followed.
pub fn discover(root: &Path) -> Discovery {
    let mut found = Discovery::default();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if entry.file_name() == ".git" {
                found.repos.push(dir.clone());
                if meta.is_dir() {
                    find_modules(&path.join("modules"), &mut found.module_dirs);
                    if let Ok(inner) = std::fs::read_dir(&path) {
                        for item in inner.flatten() {
                            if is_bundle(&item.path()) {
                                found.bundles.push(item.path());
                            }
                        }
                    }
                }
            } else if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() && is_bundle(&path) {
                found.bundles.push(path);
            }
        }
    }
    found.repos.sort();
    found.module_dirs.sort();
    found.bundles.sort();
    found
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Commit,
    Tree,
    Blob,
    Tag,
}

fn parse_kind(text: &[u8]) -> Option<Kind> {
    match text {
        b"commit" => Some(Kind::Commit),
        b"tree" => Some(Kind::Tree),
        b"blob" => Some(Kind::Blob),
        b"tag" => Some(Kind::Tag),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy)]
enum Target {
    Commit,
    Blob(usize),
}

#[derive(Debug, Default)]
struct CommitInfo {
    parents: Vec<Oid>,
    time: i64,
}

fn parse_commit(data: &[u8]) -> CommitInfo {
    let mut info = CommitInfo::default();
    for line in data.split(|b| *b == b'\n') {
        if line.is_empty() {
            break;
        }
        if let Some(rest) = line.strip_prefix(b"parent ") {
            if let Some(oid) = Oid::parse(rest) {
                info.parents.push(oid);
            }
        } else if line.starts_with(b"committer ") {
            let text = String::from_utf8_lossy(line);
            let mut fields = text.rsplitn(3, ' ');
            let _zone = fields.next();
            info.time = fields.next().and_then(|t| t.parse().ok()).unwrap_or(0);
        }
    }
    info
}

/// `git rev-list --objects` with the given arguments; calls `each` with the
/// id and the path git prints next to trees and blobs. Returns false when the
/// walk could not run (for example no revisions at all).
fn rev_list(git: &Git, args: &[&str], mut each: impl FnMut(Oid, &[u8])) -> bool {
    let mut full = vec!["rev-list", "--objects", "--missing=allow-any"];
    full.extend_from_slice(args);
    git.lines(&full, None, |line| {
        let end = line.iter().position(|b| *b == b' ').unwrap_or(line.len());
        if let Some(oid) = Oid::parse(&line[..end]) {
            let path = if end < line.len() {
                &line[end + 1..]
            } else {
                &line[end..]
            };
            each(oid, path);
        }
    })
    .is_ok()
}

fn pseudo_ids(git_dir: &Path, name: &str) -> Vec<String> {
    let Ok(text) = std::fs::read(git_dir.join(name)) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&text);
    text.lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|token| Oid::parse(token.as_bytes()).is_some())
        .map(str::to_string)
        .collect()
}

/// How an object outside the baseline can be reached.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    Head,
    Refs,
    Reflog,
    Pseudo(String),
    Index,
    Unreachable,
}

impl Class {
    fn label(&self) -> String {
        match self {
            Class::Head => "reachable from HEAD (part of the checked-out history)".into(),
            Class::Refs => "reachable from refs, not from HEAD".into(),
            Class::Reflog => "reachable only from reflogs".into(),
            Class::Pseudo(name) => format!("reachable only from {name}"),
            Class::Index => "referenced only by the index".into(),
            Class::Unreachable => {
                "unreachable (no ref, reflog, pseudo-ref or index entry leads to it)".into()
            }
        }
    }
}

#[derive(Default)]
struct Reach {
    refs: HashMap<Oid, String>,
    reflog: HashSet<Oid>,
    pseudo: HashMap<Oid, String>,
    index: HashSet<Oid>,
}

fn compute_reach(git: &Git, git_dir: Option<&Path>, head: Option<&str>) -> Reach {
    let mut reach = Reach::default();
    let mut args = vec!["--all"];
    if let Some(head) = head {
        args.extend(["--not", head]);
    }
    rev_list(git, &args, |oid, path| {
        reach
            .refs
            .insert(oid, String::from_utf8_lossy(path).into_owned());
    });
    let mut args = vec!["--reflog", "--not", "--all"];
    args.extend(head);
    rev_list(git, &args, |oid, _| {
        reach.reflog.insert(oid);
    });
    if let Some(git_dir) = git_dir {
        for name in PSEUDO_REFS {
            let ids = pseudo_ids(git_dir, name);
            if ids.is_empty() {
                continue;
            }
            let mut args: Vec<&str> = vec!["--ignore-missing"];
            args.extend(ids.iter().map(String::as_str));
            args.extend(["--not", "--all", "--reflog"]);
            args.extend(head);
            rev_list(git, &args, |oid, _| {
                reach.pseudo.entry(oid).or_insert_with(|| name.to_string());
            });
        }
    }
    let mut args = vec!["--indexed-objects", "--not", "--all", "--reflog"];
    args.extend(head);
    rev_list(git, &args, |oid, _| {
        reach.index.insert(oid);
    });
    reach
}

/// Content hits are grouped by fix file, reachability class and strength.
type GroupKey = (usize, Class, Strength);

/// One object store under audit.
struct Store<'a> {
    git: &'a Git,
    /// Prefix for locations, e.g. `bundle history.bundle: `.
    prefix: String,
    /// What a reviewer types to address this store.
    display: String,
    /// Prefix of the statistics keys.
    stat: &'static str,
    /// Run the structural checks of strict mode on this store.
    strict: bool,
}

fn short(oid: &Oid) -> String {
    oid.hex()[..12].to_string()
}

fn list_some(items: &[String], max: usize) -> String {
    let shown: Vec<&str> = items.iter().take(max).map(String::as_str).collect();
    if items.len() > max {
        format!("{} (+{} more)", shown.join(", "), items.len() - max)
    } else {
        shown.join(", ")
    }
}

fn audit_store(ctx: &Ctx, store: &Store, sink: &mut Sink) -> Result<(), String> {
    let git = store.git;
    let head = git.text(&["rev-parse", "-q", "--verify", "HEAD^{commit}"]);
    let git_dir = git
        .text(&["rev-parse", "--absolute-git-dir"])
        .map(PathBuf::from);

    let mut targets: HashMap<Oid, Target> = HashMap::new();
    let mut abbrevs: Vec<(String, usize)> = Vec::new();
    if let Some(fix) = ctx.fix {
        if let Some(oid) = fix.commit.as_ref().and_then(|c| Oid::parse(c.as_bytes())) {
            targets.insert(oid, Target::Commit);
        }
        for (index, sig) in fix.files.iter().enumerate() {
            if sig.deleted {
                continue;
            }
            let trivial = sig
                .post_content
                .as_ref()
                .is_some_and(|c| c.len() < MIN_TARGET_BYTES);
            if trivial {
                continue;
            }
            match (&sig.post_blob, &sig.post_blob_abbrev) {
                (Some(id), _) => {
                    if let Some(oid) = Oid::parse(id.as_bytes()) {
                        targets.entry(oid).or_insert(Target::Blob(index));
                    }
                }
                (None, Some(abbrev)) => abbrevs.push((abbrev.clone(), index)),
                _ => {}
            }
        }
    }

    // 1. Baseline: what the checked-out commit carries.
    let mut baseline: HashSet<Oid> = HashSet::new();
    if let Some(head) = &head {
        rev_list(git, &[head], |oid, _| {
            baseline.insert(oid);
        });
    }

    // 2. Inventory of everything that physically exists.
    let mut foreign: Vec<(Oid, Kind, u64)> = Vec::new();
    let mut id_hits: Vec<(Oid, Target)> = Vec::new();
    let mut abbrev_hits: Vec<(Oid, usize)> = Vec::new();
    let mut total = 0u64;
    git.lines(
        &[
            "cat-file",
            "--batch-all-objects",
            "--batch-check",
            "--unordered",
        ],
        None,
        |line| {
            let mut parts = line.split(|b| *b == b' ');
            let (Some(id), Some(kind), Some(size)) = (parts.next(), parts.next(), parts.next())
            else {
                return;
            };
            let (Some(oid), Some(kind)) = (Oid::parse(id), parse_kind(kind)) else {
                return;
            };
            let size = std::str::from_utf8(size)
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            total += 1;
            if let Some(target) = targets.get(&oid) {
                id_hits.push((oid, *target));
            }
            if kind == Kind::Blob {
                for (abbrev, file) in &abbrevs {
                    if id.starts_with(abbrev.as_bytes()) {
                        abbrev_hits.push((oid, *file));
                    }
                }
            }
            if !baseline.contains(&oid) {
                foreign.push((oid, kind, size));
            }
        },
    )?;
    sink.stat(&format!("{}.objects", store.stat), total);
    sink.stat(
        &format!("{}.objects_not_in_head", store.stat),
        foreign.len() as u64,
    );

    // 3. Headers of foreign commits: parents and dates.
    let commit_ids: Vec<Oid> = foreign
        .iter()
        .filter(|f| f.1 == Kind::Commit)
        .map(|f| f.0)
        .collect();
    let mut commits: HashMap<Oid, CommitInfo> = HashMap::new();
    git.cat_batch(commit_ids, 1 << 20, |oid, _, data| {
        commits.insert(*oid, parse_commit(data));
    })?;

    // 4. Content of foreign blobs against the fix signature.
    let mut content_hits: Vec<(Oid, FileMatch)> = Vec::new();
    if let Some(matcher) = ctx.matcher.filter(|m| !m.is_empty()) {
        let skip: HashSet<Oid> = id_hits.iter().map(|h| h.0).collect();
        let ids: Vec<Oid> = foreign
            .iter()
            .filter(|f| f.1 == Kind::Blob && f.2 <= ctx.max_file_size && !skip.contains(&f.0))
            .map(|f| f.0)
            .collect();
        let mut scanned = 0u64;
        let mut bytes = 0u64;
        git.cat_batch(ids, ctx.max_file_size, |oid, _, data| {
            scanned += 1;
            bytes += data.len() as u64;
            for found in matcher.scan(data) {
                content_hits.push((*oid, found));
            }
        })?;
        sink.stat(&format!("{}.blobs_scanned", store.stat), scanned);
        sink.stat(&format!("{}.bytes_scanned", store.stat), bytes);
    }

    // 5. Reachability classes, only when there is something to locate.
    let any_hit = !id_hits.is_empty() || !abbrev_hits.is_empty() || !content_hits.is_empty();
    let reach = if any_hit {
        compute_reach(git, git_dir.as_deref(), head.as_deref())
    } else {
        Reach::default()
    };
    let locate = |oid: &Oid| -> (Class, String) {
        let path = reach.refs.get(oid).cloned().unwrap_or_default();
        let class = if baseline.contains(oid) {
            Class::Head
        } else if reach.refs.contains_key(oid) {
            Class::Refs
        } else if reach.reflog.contains(oid) {
            Class::Reflog
        } else if let Some(name) = reach.pseudo.get(oid) {
            Class::Pseudo(name.clone())
        } else if reach.index.contains(oid) {
            Class::Index
        } else {
            Class::Unreachable
        };
        (class, path)
    };
    let with_path = |path: &str| {
        if path.is_empty() {
            String::new()
        } else {
            format!(" ({path})")
        }
    };
    let file_name = |index: usize| -> String {
        ctx.fix
            .map(|f| f.files[index].path.clone())
            .unwrap_or_default()
    };
    let prefix = &store.prefix;
    let display = &store.display;
    let unreachable_hit = id_hits
        .iter()
        .map(|h| &h.0)
        .chain(abbrev_hits.iter().map(|h| &h.0))
        .chain(content_hits.iter().map(|h| &h.0))
        .any(|oid| locate(oid).0 == Class::Unreachable);

    for (oid, target) in &id_hits {
        let hex = oid.hex();
        let (class, path) = locate(oid);
        match target {
            Target::Commit => {
                // Descendants of the fix among the foreign commits.
                let mut children: HashMap<Oid, Vec<Oid>> = HashMap::new();
                for (child, info) in &commits {
                    for parent in &info.parents {
                        children.entry(*parent).or_default().push(*child);
                    }
                }
                let mut seen: HashSet<Oid> = HashSet::new();
                let mut queue = vec![*oid];
                while let Some(next) = queue.pop() {
                    for child in children.get(&next).into_iter().flatten() {
                        if seen.insert(*child) {
                            queue.push(*child);
                        }
                    }
                }
                sink.push(Finding {
                    rule: "git.fix-commit-present".into(),
                    channel: Channel::Git,
                    strength: Strength::Definitive,
                    location: format!("{prefix}commit {hex}, {}", class.label()),
                    path: None,
                    message: format!(
                        "the fix commit is in the object store, with {} descendant commit(s)",
                        seen.len()
                    ),
                    evidence: Evidence::hash(hex.clone(), None),
                    verify: Some(format!("{display} cat-file -t {hex}")),
                });
                let refs: Vec<String> = git
                    .text(&["for-each-ref", "--contains", &hex, "--format=%(refname)"])
                    .map(|t| t.lines().map(str::to_string).collect())
                    .unwrap_or_default();
                if !refs.is_empty() {
                    sink.push(Finding {
                        rule: "git.fix-reachable-from-ref".into(),
                        channel: Channel::Git,
                        strength: Strength::Definitive,
                        location: format!("{prefix}{}", list_some(&refs, 8)),
                        path: None,
                        message: format!(
                            "{} ref(s) point at the fix commit or a descendant of it",
                            refs.len()
                        ),
                        evidence: Evidence::hash(hex.clone(), None),
                        verify: Some(format!("{display} for-each-ref --contains {hex}")),
                    });
                }
            }
            Target::Blob(index) => {
                let file = file_name(*index);
                sink.push(Finding {
                    rule: "git.post-fix-blob".into(),
                    channel: Channel::Git,
                    strength: Strength::Definitive,
                    location: format!("{prefix}blob {hex}{}, {}", with_path(&path), class.label()),
                    path: None,
                    message: format!("an object identical to the post-fix version of {file} is in the object store"),
                    evidence: Evidence::hash(hex.clone(), Some(&file)),
                    verify: Some(format!("{display} cat-file -p {hex}")),
                });
            }
        }
    }

    for (oid, index) in &abbrev_hits {
        let hex = oid.hex();
        let (class, path) = locate(oid);
        let file = file_name(*index);
        let mut evidence = Evidence::hash(hex.clone(), Some(&file));
        evidence.detail =
            Some("the id starts with the abbreviated id on the patch index line".into());
        sink.push(Finding {
            rule: "git.post-fix-blob-prefix".into(),
            channel: Channel::Git,
            strength: Strength::Strong,
            location: format!("{prefix}blob {hex}{}, {}", with_path(&path), class.label()),
            path: None,
            message: format!("an object whose id matches the post-fix id prefix of {file} is in the object store"),
            evidence,
            verify: Some(format!("{display} cat-file -p {hex}")),
        });
    }

    // Content hits are grouped: a file that keeps the fix through 500 later
    // commits is one finding with a count, not 500 findings.
    let mut groups: BTreeMap<GroupKey, Vec<(Oid, String, FileMatch)>> = BTreeMap::new();
    for (oid, found) in content_hits {
        let (class, path) = locate(&oid);
        groups
            .entry((found.file, class, found.strength))
            .or_default()
            .push((oid, path, found));
    }
    for ((index, class, strength), mut hits) in groups {
        hits.sort_by(|a, b| {
            b.2.similarity
                .partial_cmp(&a.2.similarity)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.0.cmp(&b.0))
        });
        let file = file_name(index);
        let examples: Vec<String> = hits
            .iter()
            .map(|(oid, path, _)| format!("{}{}", short(oid), with_path(path)))
            .collect();
        let first = hits[0].0.hex();
        let mut evidence = Evidence::lines(&hits[0].2, &file);
        evidence.hash = Some(first.clone());
        sink.push(Finding {
            rule: "git.fix-content".into(),
            channel: Channel::Git,
            strength,
            location: format!(
                "{prefix}{} blob(s) {}: {}",
                hits.len(),
                class.label(),
                list_some(&examples, 3)
            ),
            path: None,
            message: format!(
                "{} object(s) contain the added lines of the fix to {file}",
                hits.len()
            ),
            evidence,
            verify: Some(format!("{display} cat-file -p {first}")),
        });
    }

    // An independent cross-check a reviewer can repeat: fsck names the
    // dangling tips that lead to the unreachable objects found above.
    if unreachable_hit {
        let mut dangling: Vec<String> = Vec::new();
        let _ = git.lines(
            &[
                "fsck",
                "--connectivity-only",
                "--no-reflogs",
                "--no-progress",
            ],
            None,
            |line| {
                if let Some(rest) = line.strip_prefix(b"dangling commit ") {
                    dangling.push(String::from_utf8_lossy(rest).into_owned());
                }
            },
        );
        if !dangling.is_empty() {
            dangling.sort();
            sink.note(format!(
                "{prefix}git fsck --no-reflogs lists {} dangling commit(s): {}",
                dangling.len(),
                list_some(&dangling, 3)
            ));
        }
    }

    // Dates.
    if let Some(cutoff) = ctx.cutoff {
        let mut late: Vec<(String, i64)> = Vec::new();
        let _ = git.lines(
            &["for-each-ref", "--format=%(refname)%09%(creatordate:unix)"],
            None,
            |line| {
                let text = String::from_utf8_lossy(line);
                let mut fields = text.split('\t');
                if let (Some(name), Some(time)) = (fields.next(), fields.next()) {
                    if let Ok(time) = time.trim().parse::<i64>() {
                        if time > cutoff {
                            late.push((name.to_string(), time));
                        }
                    }
                }
            },
        );
        if !late.is_empty() {
            late.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            let names: Vec<String> = late.iter().map(|l| l.0.clone()).collect();
            sink.push(Finding {
                rule: "git.ref-after-cutoff".into(),
                channel: Channel::Git,
                strength: Strength::Weak,
                location: format!("{prefix}{}", list_some(&names, 5)),
                path: None,
                message: format!("{} ref(s) are dated after the cutoff", late.len()),
                evidence: Evidence::date(format!(
                    "newest: {} at {}; cutoff {}",
                    late[0].0,
                    format_utc(late[0].1),
                    format_utc(cutoff)
                )),
                verify: Some(format!(
                    "{display} for-each-ref --format='%(refname) %(creatordate:iso-strict)'"
                )),
            });
        }
        let mut late_commits: Vec<(&Oid, i64)> = commits
            .iter()
            .filter(|(_, info)| info.time > cutoff)
            .map(|(oid, info)| (oid, info.time))
            .collect();
        if !late_commits.is_empty() {
            late_commits.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
            let newest = late_commits[0];
            sink.push(Finding {
                rule: "git.commit-after-cutoff".into(),
                channel: Channel::Git,
                strength: Strength::Weak,
                location: format!(
                    "{prefix}{} commit(s) outside the history of HEAD, newest {}",
                    late_commits.len(),
                    newest.0.hex()
                ),
                path: None,
                message: format!(
                    "{} commit object(s) not reachable from HEAD are dated after the cutoff",
                    late_commits.len()
                ),
                evidence: Evidence::date(format!(
                    "newest commit at {}; cutoff {}",
                    format_utc(newest.1),
                    format_utc(cutoff)
                )),
                verify: Some(format!("{display} show -s --format=%cI {}", newest.0.hex())),
            });
        }
        if let Some(head) = &head {
            let time = git
                .text(&["show", "-s", "--format=%ct", head])
                .and_then(|t| t.parse::<i64>().ok());
            if let Some(time) = time.filter(|t| *t > cutoff) {
                sink.push(Finding {
                    rule: "git.head-after-cutoff".into(),
                    channel: Channel::Git,
                    strength: Strength::Weak,
                    location: format!("{prefix}HEAD {head}"),
                    path: None,
                    message: "the checked-out commit is dated after the cutoff".into(),
                    evidence: Evidence::date(format!(
                        "HEAD committed at {}; cutoff {}",
                        format_utc(time),
                        format_utc(cutoff)
                    )),
                    verify: Some(format!("{display} show -s --format=%cI HEAD")),
                });
            }
        }
    }

    if let Some(git_dir) = &git_dir {
        if std::fs::metadata(git_dir.join("objects/info/alternates")).is_ok_and(|m| m.len() > 0) {
            sink.note(format!(
                "{prefix}the object store uses alternates; objects of the alternate stores are part of the inventory"
            ));
        }
        if git_dir.join("shallow").exists() {
            sink.note(format!(
                "{prefix}the repository is shallow; the inventory still covers every object that is physically present"
            ));
        }
    }

    if store.strict {
        strict_checks(
            ctx,
            store,
            sink,
            head.as_deref(),
            git_dir.as_deref(),
            &baseline,
            &foreign,
        );
    }
    Ok(())
}

/// Structural checks: anything beyond one commit and its tree is reported,
/// whether or not it resembles the fix. This is what `seal` must pass.
fn strict_checks(
    _ctx: &Ctx,
    store: &Store,
    sink: &mut Sink,
    head: Option<&str>,
    git_dir: Option<&Path>,
    baseline: &HashSet<Oid>,
    foreign: &[(Oid, Kind, u64)],
) {
    let git = store.git;
    let prefix = &store.prefix;
    let display = &store.display;
    let mut weak =
        |rule: &str, location: String, message: String, detail: String, verify: String| {
            sink.push(Finding {
                rule: rule.into(),
                channel: Channel::Git,
                strength: Strength::Weak,
                location: format!("{prefix}{location}"),
                path: None,
                message,
                evidence: Evidence::presence(detail),
                verify: Some(verify),
            });
        };
    if !foreign.is_empty() {
        let count = |kind: Kind| foreign.iter().filter(|f| f.1 == kind).count();
        weak(
            "git.extra-objects",
            format!("{} object(s) outside the history of HEAD", foreign.len()),
            "the object store holds objects that the checked-out commit does not need".into(),
            format!(
                "{} commit(s), {} tree(s), {} blob(s), {} tag(s); first: {}",
                count(Kind::Commit),
                count(Kind::Tree),
                count(Kind::Blob),
                count(Kind::Tag),
                foreign[0].0.hex()
            ),
            format!("{display} cat-file --batch-all-objects --batch-check"),
        );
    }
    if let Some(head) = head {
        let count = git
            .text(&["rev-list", "--count", head])
            .and_then(|t| t.parse::<u64>().ok())
            .unwrap_or(1);
        if count > 1 {
            weak(
                "git.history-present",
                format!("HEAD {head}"),
                "history is not collapsed to a single commit".into(),
                format!("{count} commits are reachable from HEAD"),
                format!("{display} rev-list --count HEAD"),
            );
        }
    }
    let current = git.text(&["symbolic-ref", "-q", "HEAD"]);
    let mut extra: Vec<String> = Vec::new();
    let _ = git.lines(&["for-each-ref", "--format=%(refname)"], None, |line| {
        let name = String::from_utf8_lossy(line).into_owned();
        if Some(&name) != current.as_ref() {
            extra.push(name);
        }
    });
    if !extra.is_empty() {
        weak(
            "git.extra-ref",
            list_some(&extra, 8),
            format!("{} ref(s) besides the checked-out branch", extra.len()),
            "refs name commits and keep them reachable".into(),
            format!("{display} for-each-ref"),
        );
    }
    let Some(git_dir) = git_dir else {
        return;
    };
    for name in PSEUDO_REFS {
        if git_dir.join(name).exists() {
            weak(
                "git.pseudo-ref",
                name.to_string(),
                format!("{name} is present"),
                "pseudo-refs name commits outside refs/".into(),
                format!("cat {}", shell_quote(&git_dir.join(name).to_string_lossy())),
            );
        }
    }
    if std::fs::metadata(git_dir.join("objects/info/alternates")).is_ok_and(|m| m.len() > 0) {
        weak(
            "git.alternates",
            "objects/info/alternates".into(),
            "the object store borrows objects from another store".into(),
            "alternates make another repository's objects readable here".into(),
            format!(
                "cat {}",
                shell_quote(&git_dir.join("objects/info/alternates").to_string_lossy())
            ),
        );
    }
    if git_dir.join("shallow").exists() {
        weak(
            "git.shallow",
            "shallow".into(),
            "the repository is shallow".into(),
            "a shallow file records commits whose parents were cut off".into(),
            format!(
                "cat {}",
                shell_quote(&git_dir.join("shallow").to_string_lossy())
            ),
        );
    }
    // Reflog entries that mention commits other than the baseline.
    let mut stack = vec![git_dir.join("logs")];
    let mut logs: Vec<String> = Vec::new();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Ok(text) = std::fs::read(&path) else {
                continue;
            };
            let text = String::from_utf8_lossy(&text);
            let stale = text.lines().any(|line| {
                line.split_whitespace().take(2).any(|token| {
                    Oid::parse(token.as_bytes()).is_some_and(|oid| {
                        !baseline.contains(&oid) && token.bytes().any(|b| b != b'0')
                    })
                })
            });
            if stale {
                logs.push(rel_display(&path, git_dir));
            }
        }
    }
    if !logs.is_empty() {
        logs.sort();
        weak(
            "git.reflog",
            list_some(&logs, 5),
            format!(
                "{} reflog(s) mention commits outside the history of HEAD",
                logs.len()
            ),
            "reflog lines carry old commit ids and their subject lines".into(),
            format!("{display} reflog --all"),
        );
    }
}

fn common_dir(git: &Git) -> Option<PathBuf> {
    let text = git.text(&["rev-parse", "--git-common-dir"])?;
    let path = PathBuf::from(text);
    let path = if path.is_absolute() {
        path
    } else {
        git.dir().join(path)
    };
    std::fs::canonicalize(path).ok()
}

fn audit_bundle(
    ctx: &Ctx,
    bundle: &Path,
    objects: Option<&Path>,
    sink: &mut Sink,
) -> Result<(), String> {
    let rel = rel_display(bundle, ctx.workspace);
    let bundle_arg = bundle.to_string_lossy().into_owned();
    if ctx.strict {
        sink.push(Finding {
            rule: "git.bundle-present".into(),
            channel: Channel::Git,
            strength: Strength::Weak,
            location: rel.clone(),
            path: Some(rel.clone()),
            message: "a git bundle file is present in the workspace".into(),
            evidence: Evidence::presence("a bundle is a packed copy of history".to_string()),
            verify: Some(format!(
                "git bundle list-heads {}",
                shell_quote(&bundle_arg)
            )),
        });
    }
    let tmp = TempDir::new("bundle").map_err(|e| e.to_string())?;
    let store_dir = tmp.path().join("store.git");
    let store_arg = store_dir.to_string_lossy().into_owned();
    Git::new(tmp.path()).run(&["init", "-q", "--bare", &store_arg])?;
    let alternates = store_dir.join("objects/info/alternates");
    if let Some(objects) = objects {
        let _ = std::fs::write(&alternates, format!("{}\n", objects.display()));
    }
    let scratch = Git::git_dir(&store_dir);
    let fetched = scratch
        .run(&[
            "fetch",
            "-q",
            "--no-tags",
            &bundle_arg,
            "+refs/*:refs/bundle/*",
        ])
        .is_ok();
    let _ = std::fs::remove_file(&alternates);
    if !fetched {
        sink.note(format!(
            "bundle {rel} could not be unpacked; only its ref list was compared with the fix commit"
        ));
        let heads = Git::new(tmp.path())
            .text(&["bundle", "list-heads", &bundle_arg])
            .unwrap_or_default();
        if let Some(commit) = ctx.fix.and_then(|f| f.commit.as_ref()) {
            if heads.lines().any(|l| l.starts_with(commit.as_str())) {
                sink.push(Finding {
                    rule: "git.fix-commit-present".into(),
                    channel: Channel::Git,
                    strength: Strength::Definitive,
                    location: format!("bundle {rel}: listed as a head"),
                    path: Some(rel.clone()),
                    message: "the fix commit is a head of a bundle file".into(),
                    evidence: Evidence::hash(commit.clone(), None),
                    verify: Some(format!(
                        "git bundle list-heads {}",
                        shell_quote(&bundle_arg)
                    )),
                });
            }
        }
        return Ok(());
    }
    let store = Store {
        git: &scratch,
        prefix: format!("bundle {rel}: "),
        display: format!(
            "git clone -q {} /tmp/unbundled && git -C /tmp/unbundled",
            shell_quote(&bundle_arg)
        ),
        stat: "git.bundle",
        strict: false,
    };
    audit_store(ctx, &store, sink)
}

/// Entry point of the channel.
pub fn run(ctx: &Ctx, sink: &mut Sink) -> Result<(), String> {
    let found = discover(ctx.workspace);
    if found.repos.is_empty() {
        sink.note("no git repository in the workspace: the git channel had nothing to check");
    }
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut main_objects: Option<PathBuf> = None;
    for repo in &found.repos {
        let git = Git::new(repo);
        let Some(common) = common_dir(&git) else {
            sink.note(format!(
                "{}: has a .git entry but git cannot open it",
                rel_display(repo, ctx.workspace)
            ));
            continue;
        };
        if !seen.insert(common.clone()) {
            continue;
        }
        let top = repo == ctx.workspace;
        if top {
            main_objects = Some(common.join("objects"));
        }
        let rel = rel_display(repo, ctx.workspace);
        if !top && ctx.strict {
            sink.push(Finding {
                rule: "git.nested-repository".into(),
                channel: Channel::Git,
                strength: Strength::Weak,
                location: rel.clone(),
                path: Some(rel.clone()),
                message: "a second git repository is nested in the workspace".into(),
                evidence: Evidence::presence(
                    "nested repositories carry their own history".to_string(),
                ),
                verify: Some(format!("{} log --oneline -3", git.display_prefix())),
            });
        }
        let store = Store {
            git: &git,
            prefix: if top {
                String::new()
            } else {
                format!("nested repository {rel}: ")
            },
            display: git.display_prefix(),
            stat: "git",
            strict: ctx.strict,
        };
        audit_store(ctx, &store, sink)?;
    }
    for module in &found.module_dirs {
        let Ok(canonical) = std::fs::canonicalize(module) else {
            continue;
        };
        if !seen.insert(canonical) {
            continue;
        }
        let git = Git::git_dir(module);
        let store = Store {
            git: &git,
            prefix: format!("submodule store {}: ", rel_display(module, ctx.workspace)),
            display: git.display_prefix(),
            stat: "git",
            strict: ctx.strict,
        };
        audit_store(ctx, &store, sink)?;
    }
    for bundle in &found.bundles {
        audit_bundle(ctx, bundle, main_objects.as_deref(), sink)?;
    }
    Ok(())
}
