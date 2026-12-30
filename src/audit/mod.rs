//! `audit`: find every place the reference fix is reachable in a workspace.
//!
//! Each channel is a module with one entry point,
//! `run(&Ctx, &mut Sink) -> Result<(), String>`, registered in [`CHANNELS`].
//! Adding a channel means adding a module and one line to that table.

pub mod files;
pub mod git;
pub mod hidden_tests;
pub mod time;
pub mod walk;

use crate::fix::{FixSpec, Matcher, Resolution, DEFAULT_THRESHOLD};
use crate::gitio::Git;
use crate::model::{
    AuditReport, Channel, Finding, FixFileSummary, FixSummary, SCHEMA_VERSION, TOOL_NAME,
    TOOL_VERSION,
};
use crate::patch;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct AuditOptions {
    pub workspace: PathBuf,
    /// Reference fix as a unified diff.
    pub fix_patch: Option<PathBuf>,
    /// Reference fix as a commit id; resolved inside the workspace repository.
    pub fix_commit: Option<String>,
    /// Hidden tests as a unified diff; every file in it counts as a test.
    pub tests_patch: Option<PathBuf>,
    /// Unix seconds. Anything dated later is reported.
    pub cutoff: Option<i64>,
    /// Report leftover history, caches and leftovers even when their content
    /// does not match the fix. This is the mode `seal` verifies with.
    pub strict: bool,
    /// Extra directories to scan with the files channel (caches outside the
    /// workspace).
    pub include: Vec<PathBuf>,
    pub threshold: f64,
    /// Blobs and files larger than this are not compared line by line.
    pub max_file_size: u64,
}

impl AuditOptions {
    pub fn new(workspace: impl Into<PathBuf>) -> AuditOptions {
        AuditOptions {
            workspace: workspace.into(),
            fix_patch: None,
            fix_commit: None,
            tests_patch: None,
            cutoff: None,
            strict: false,
            include: Vec::new(),
            threshold: DEFAULT_THRESHOLD,
            max_file_size: 8 * 1024 * 1024,
        }
    }
}

/// Where channels put what they find.
#[derive(Debug, Default)]
pub struct Sink {
    pub findings: Vec<Finding>,
    pub notes: Vec<String>,
    pub stats: BTreeMap<String, u64>,
}

impl Sink {
    pub fn push(&mut self, finding: Finding) {
        debug_assert!(
            crate::model::RULES.contains(&finding.rule.as_str()),
            "rule {} is not in model::RULES",
            finding.rule
        );
        self.findings.push(finding);
    }

    pub fn note(&mut self, note: impl Into<String>) {
        let note = note.into();
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }

    pub fn stat(&mut self, key: &str, add: u64) {
        *self.stats.entry(key.to_string()).or_insert(0) += add;
    }
}

/// Everything a channel needs to know.
pub struct Ctx<'a> {
    pub workspace: &'a Path,
    pub include: &'a [PathBuf],
    pub fix: Option<&'a FixSpec>,
    pub matcher: Option<&'a Matcher<'a>>,
    pub cutoff: Option<i64>,
    pub strict: bool,
    pub max_file_size: u64,
    /// File metadata of the workspace and the include directories.
    pub tree: &'a walk::Tree,
    /// Content matches and archive dates from the single pass over `tree`.
    pub scan: &'a walk::Scan,
}

type ChannelFn = fn(&Ctx, &mut Sink) -> Result<(), String>;

/// The channel table. Order is the order of execution.
pub const CHANNELS: &[(Channel, ChannelFn)] = &[
    (Channel::Git, git::run),
    (Channel::Files, files::run),
    (Channel::Time, time::run),
    (Channel::Tests, hidden_tests::run),
];

fn is_full_id(text: &str) -> bool {
    (text.len() == 40 || text.len() == 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether a file entry of a patch says anything about content. Headers
/// without a hunk that could be read, a change of mode and the rename of
/// an unchanged file do not: the file after such a "fix" is the file as it
/// was, and every workspace that has the file would be reported.
fn changes_content(file: &patch::FilePatch) -> bool {
    let edits = file.hunks.iter().any(|hunk| {
        hunk.lines
            .iter()
            .any(|line| line.kind != patch::LineKind::Context)
    });
    edits || file.binary || file.old_blob.is_some() || file.new_blob.is_some()
}

/// A path of the patch that is absolute or climbs with `..`. The files of a
/// patch are looked up in the workspace; such a path would be opened
/// outside it.
fn path_outside(patch: &patch::Patch) -> Option<&str> {
    use std::path::{Component, Path};
    patch
        .files
        .iter()
        .flat_map(|file| [file.old_path.as_deref(), file.new_path.as_deref()])
        .flatten()
        .find(|path| {
            Path::new(path)
                .components()
                .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
        })
}

/// Build the fix signature from the options and the workspace.
pub fn load_fix(opts: &AuditOptions, sink: &mut Sink) -> Result<(Option<FixSpec>, String), String> {
    // A work tree, or a bare repository given as the workspace.
    let opened = git::open_workspace(&opts.workspace);
    let repo = opened.is_some();
    let git = opened.unwrap_or_else(|| Git::new(&opts.workspace));
    let head = if repo {
        git.text(&["rev-parse", "-q", "--verify", "HEAD^{commit}"])
    } else {
        None
    };
    let mut source = Vec::new();
    let mut patch_bytes: Option<Vec<u8>> = None;
    if let Some(path) = &opts.fix_patch {
        let bytes = std::fs::read(path)
            .map_err(|e| format!("cannot read fix patch {}: {e}", path.display()))?;
        patch_bytes = Some(bytes);
        source.push("patch");
    }
    let mut commit_full: Option<String> = None;
    if let Some(sha) = &opts.fix_commit {
        source.push("commit");
        let resolved = if repo {
            git.text(&["rev-parse", "-q", "--verify", &format!("{sha}^{{commit}}")])
        } else {
            None
        };
        match resolved {
            Some(full) => {
                if patch_bytes.is_none() {
                    let has_parent = git
                        .text(&["rev-parse", "-q", "--verify", &format!("{full}^1")])
                        .is_some();
                    let parent = format!("{full}^1");
                    let args: Vec<&str> = if has_parent {
                        vec!["diff-tree", "-p", "--full-index", "-M", &parent, &full]
                    } else {
                        vec!["diff-tree", "-p", "--full-index", "--root", &full]
                    };
                    patch_bytes = Some(git.run(&args)?);
                }
                commit_full = Some(full);
            }
            None if is_full_id(sha) => {
                // The id of a file, a directory or a tag of one is in the
                // store, but it is not a fix commit.
                if repo {
                    if let Some(kind) = git.text(&["cat-file", "-t", sha]) {
                        return Err(format!(
                            "--fix-commit {sha} is a {kind} in the workspace, not a commit"
                        ));
                    }
                }
                commit_full = Some(sha.to_ascii_lowercase());
                if patch_bytes.is_none() {
                    sink.note(format!(
                        "fix commit {sha} is not in the workspace object store and no patch was given: only the commit id is checked; pass --fix PATCH for content checks"
                    ));
                }
            }
            None => {
                return Err(format!(
                    "--fix-commit {sha} cannot be resolved in the workspace; give the full commit id or pass --fix PATCH"
                ));
            }
        }
    }
    let mut test_start = usize::MAX;
    let mut parsed = match &patch_bytes {
        Some(bytes) => {
            let mut parsed = patch::parse(bytes).map_err(|e| format!("fix patch: {e}"))?;
            parsed.files.retain(changes_content);
            if let (Some(path), Some(file)) = (path_outside(&parsed), &opts.fix_patch) {
                return Err(format!(
                    "--fix {}: the path {path} leaves the workspace",
                    file.display()
                ));
            }
            Some(parsed)
        }
        None => None,
    };
    if let Some(path) = &opts.tests_patch {
        let bytes = std::fs::read(path)
            .map_err(|e| format!("cannot read tests patch {}: {e}", path.display()))?;
        let mut tests = patch::parse(&bytes).map_err(|e| format!("tests patch: {e}"))?;
        tests.files.retain(changes_content);
        if tests.files.is_empty() {
            return Err(format!(
                "--tests {}: the patch contains no file changes",
                path.display()
            ));
        }
        if let Some(outside) = path_outside(&tests) {
            return Err(format!(
                "--tests {}: the path {outside} leaves the workspace",
                path.display()
            ));
        }
        let target = parsed.get_or_insert_with(patch::Patch::default);
        test_start = target.files.len();
        target.files.extend(tests.files);
        source.push("tests");
    }
    let Some(parsed) = parsed else {
        let spec = commit_full.map(FixSpec::id_only);
        let label = if source.is_empty() {
            "none".to_string()
        } else {
            source.join("+")
        };
        return Ok((spec, label));
    };
    if parsed.files.is_empty() && commit_full.is_none() {
        return Err(match &opts.fix_patch {
            Some(file) => format!(
                "--fix {}: the patch contains no file changes",
                file.display()
            ),
            None => "the fix patch contains no file changes".into(),
        });
    }
    let mut spec = FixSpec::from_patch(parsed);
    spec.commit = commit_full;
    for index in 0..spec.files.len() {
        if index >= test_start {
            spec.files[index].is_test = true;
        }
        let sig = &spec.files[index];
        if sig.binary {
            continue;
        }
        let pre_path = sig.old_path.clone().unwrap_or_else(|| sig.path.clone());
        let pre: Option<Vec<u8>> = if sig.new_file {
            Some(Vec::new())
        } else if head.is_some() {
            // A path inside a submodule is not in the tree of HEAD: fall
            // back to the file on disk.
            git.run(&["cat-file", "blob", &format!("HEAD:{pre_path}")])
                .ok()
                .or_else(|| std::fs::read(opts.workspace.join(&pre_path)).ok())
        } else {
            std::fs::read(opts.workspace.join(&pre_path)).ok()
        };
        let Some(pre) = pre else {
            sink.note(format!(
                "{pre_path}: pre-fix file not found in the workspace; matching uses the patch alone"
            ));
            continue;
        };
        match spec.resolve_file(index, &pre) {
            Resolution::Applies { exact: true } => {}
            Resolution::Applies { exact: false } => sink.note(format!(
                "{pre_path}: the fix applies only when trailing whitespace is ignored; the post-fix object id is unknown unless the patch carries a full index line"
            )),
            Resolution::AlreadyApplied { .. } => sink.note(format!(
                "{pre_path}: the snapshot already contains the fix (the reversed patch applies to it)"
            )),
            Resolution::Diverged { has_fix: true } => sink.note(format!(
                "{pre_path}: the fix does not apply, and the file already holds its added lines; it is compared as found"
            )),
            Resolution::Diverged { has_fix: false } => {
                if !spec.files[index].deleted {
                    sink.note(format!(
                        "{pre_path}: the fix does not apply to the checked-out version; the post-fix object id is unknown unless the patch carries a full index line"
                    ));
                }
            }
        }
        if spec.files[index].post_blob.is_none() && !spec.files[index].deleted {
            if let Some(content) = &spec.files[index].post_content {
                spec.files[index].post_blob = git.hash_object(content);
            }
        }
    }
    // With the id known and the object in the store, read the exact bytes.
    if repo {
        for sig in spec.files.iter_mut() {
            if sig.post_content.is_none() {
                if let Some(id) = &sig.post_blob {
                    sig.post_content = git.run(&["cat-file", "blob", id]).ok();
                }
            }
        }
    }
    Ok((Some(spec), source.join("+")))
}

/// Run every channel and assemble the report.
pub fn run(opts: &AuditOptions) -> Result<AuditReport, String> {
    if !opts.workspace.is_dir() {
        return Err(format!(
            "workspace {} is not a directory",
            opts.workspace.display()
        ));
    }
    for dir in &opts.include {
        if !dir.is_dir() {
            return Err(format!("--include {} is not a directory", dir.display()));
        }
    }
    let mut sink = Sink::default();
    let (spec, source) = load_fix(opts, &mut sink)?;
    let matcher = spec.as_ref().map(|s| Matcher::new(s, opts.threshold));
    // Other work trees of the same repository are checkouts next to the
    // workspace: their files are compared like an --include directory.
    let mut include = opts.include.clone();
    for other in git::linked_worktrees(&opts.workspace) {
        if other.path.is_dir() && !include.contains(&other.path) {
            sink.note(format!(
                "linked work tree {} is scanned as well",
                other.path.display()
            ));
            include.push(other.path);
        }
    }
    let tree = walk::walk(&opts.workspace, &include);
    let scan = walk::scan(
        &tree,
        spec.as_ref(),
        matcher.as_ref(),
        opts.cutoff.is_some(),
        opts.max_file_size,
    );
    let ctx = Ctx {
        workspace: &opts.workspace,
        include: &include,
        fix: spec.as_ref(),
        matcher: matcher.as_ref(),
        cutoff: opts.cutoff,
        strict: opts.strict,
        max_file_size: opts.max_file_size,
        tree: &tree,
        scan: &scan,
    };
    for (_, channel) in CHANNELS {
        channel(&ctx, &mut sink)?;
    }
    let mut findings = sink.findings;
    findings.sort_by(|a, b| {
        b.strength
            .cmp(&a.strength)
            .then(a.channel.cmp(&b.channel))
            .then(a.rule.cmp(&b.rule))
            .then(a.location.cmp(&b.location))
    });
    findings.dedup();
    let fix = FixSummary {
        source,
        commit: spec.as_ref().and_then(|s| s.commit.clone()),
        files: spec
            .as_ref()
            .map(|s| {
                s.files
                    .iter()
                    .map(|f| FixFileSummary {
                        path: f.path.clone(),
                        added_lines: f.raw_added,
                        significant_added_lines: f.added.len(),
                        post_blob: f.post_blob.clone(),
                        is_test: f.is_test,
                    })
                    .collect()
            })
            .unwrap_or_default(),
    };
    Ok(AuditReport {
        schema_version: SCHEMA_VERSION.into(),
        tool: TOOL_NAME.into(),
        tool_version: TOOL_VERSION.into(),
        command: "audit".into(),
        workspace: opts.workspace.to_string_lossy().into_owned(),
        fix,
        cutoff: opts.cutoff.map(crate::util::format_utc),
        strict: opts.strict,
        clean: findings.is_empty(),
        summary: AuditReport::summarize(&findings),
        findings,
        stats: sink.stats,
        notes: sink.notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Evidence, Strength, RULES};

    fn finding(rule: &str) -> Finding {
        Finding {
            rule: rule.into(),
            channel: Channel::Git,
            strength: Strength::Weak,
            location: "refs/heads/main".into(),
            path: None,
            message: "a ref".into(),
            evidence: Evidence::presence("present"),
            verify: None,
        }
    }

    #[test]
    fn the_sink_keeps_findings_in_order_adds_counters_and_drops_repeated_notes() {
        let mut sink = Sink::default();
        sink.push(finding("git.extra-ref"));
        sink.push(finding("git.reflog"));
        let rules: Vec<&str> = sink.findings.iter().map(|f| f.rule.as_str()).collect();
        assert_eq!(rules, ["git.extra-ref", "git.reflog"]);

        sink.stat("git.objects", 3);
        sink.stat("git.objects", 4);
        sink.stat("files.entries", 0);
        assert_eq!(sink.stats["git.objects"], 7);
        assert_eq!(sink.stats["files.entries"], 0);

        sink.note("first");
        sink.note("second");
        sink.note(String::from("first"));
        assert_eq!(sink.notes, ["first", "second"]);
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "is not in model::RULES")]
    fn a_rule_that_is_not_registered_stops_a_debug_build() {
        Sink::default().push(finding("git.no-such-rule"));
    }

    #[test]
    fn every_channel_runs_once_and_every_rule_belongs_to_a_channel() {
        let order: Vec<&str> = CHANNELS
            .iter()
            .map(|(channel, _)| channel.as_str())
            .collect();
        assert_eq!(order, ["git", "files", "time", "tests"]);
        for rule in RULES {
            let (channel, what) = rule.split_once('.').expect("channel.what");
            assert!(order.contains(&channel), "{rule}");
            assert!(
                !what.is_empty()
                    && what
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "{rule}"
            );
        }
    }

    #[test]
    fn a_full_object_id_has_forty_or_sixty_four_hex_digits() {
        assert!(is_full_id(&"a1".repeat(20)));
        assert!(is_full_id(&"A1".repeat(32)));
        assert!(!is_full_id(&"a1".repeat(19)));
        assert!(!is_full_id(&"g1".repeat(20)));
        assert!(!is_full_id(""));
        assert!(!is_full_id("HEAD"));
    }
}
