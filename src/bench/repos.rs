//! The same check on real repositories.
//!
//! `bench/manifest.json` names public projects and, for each, an ordinary
//! bug fix and its parent commit. For every entry the bench clones the
//! project (the only step that needs the network), prepares the task
//! workspace the naive way (clone, check out the parent of the fix), audits
//! it, seals it, audits the sealed copy, and checks that the bundle brings
//! the fix commit back.

use super::fixture::git_at;
use crate::audit::{self, AuditOptions};
use crate::model::Strength;
use crate::seal::{self, SealOptions};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub repositories: Vec<Entry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Entry {
    pub name: String,
    pub url: String,
    pub license: String,
    /// The commit the task starts from: the parent of the fix.
    pub base_commit: String,
    pub fix_commit: String,
    /// What the fix is about, in a few words.
    pub about: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RepoResult {
    pub name: String,
    pub url: String,
    pub license: String,
    pub base_commit: String,
    pub fix_commit: String,
    pub about: String,
    pub fix_subject: String,
    pub fix_files: usize,
    pub fix_added_lines: usize,
    pub commits: u64,
    pub commits_after_base: u64,
    pub objects: u64,
    pub naive_definitive: usize,
    pub naive_strong: usize,
    pub naive_weak: usize,
    pub naive_channels: String,
    pub naive_rules: Vec<String>,
    pub naive_audit_seconds: f64,
    pub seal_seconds: f64,
    pub sealed: bool,
    pub sealed_objects: u64,
    pub sealed_findings: usize,
    pub sealed_audit_seconds: f64,
    /// After fetching the bundle into a clone of the sealed copy, the fix
    /// commit is there again.
    pub bundle_restores_fix: bool,
}

pub fn load_manifest(path: &Path) -> Result<Manifest, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read manifest {}: {e}", path.display()))?;
    let manifest: Manifest =
        serde_json::from_str(&text).map_err(|e| format!("manifest {}: {e}", path.display()))?;
    let full_id = |id: &str| id.len() >= 40 && id.bytes().all(|b| b.is_ascii_hexdigit());
    for entry in &manifest.repositories {
        if !full_id(&entry.base_commit) || !full_id(&entry.fix_commit) {
            return Err(format!(
                "manifest {}: {} must pin full commit ids",
                path.display(),
                entry.name
            ));
        }
        if entry.name.is_empty()
            || !entry
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
        {
            return Err(format!(
                "manifest {}: '{}' is not usable as a directory name",
                path.display(),
                entry.name
            ));
        }
    }
    Ok(manifest)
}

/// Clone with the user's own git configuration: proxies and certificates
/// are theirs to set up.
fn fetch_upstream(entry: &Entry, dir: &Path) -> Result<(), String> {
    let have = |id: &str| {
        dir.is_dir() && git_at(dir, 0, &["cat-file", "-e", &format!("{id}^{{commit}}")]).is_ok()
    };
    if have(&entry.fix_commit) && have(&entry.base_commit) {
        return Ok(());
    }
    let _ = std::fs::remove_dir_all(dir);
    let status = Command::new("git")
        .args(["clone", "--quiet", "--bare", &entry.url])
        .arg(dir)
        .stdin(Stdio::null())
        .status()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !status.success() {
        return Err(format!(
            "{}: git clone {} failed (this step needs the network)",
            entry.name, entry.url
        ));
    }
    if !have(&entry.fix_commit) || !have(&entry.base_commit) {
        return Err(format!(
            "{}: the pinned commits are not in {}",
            entry.name, entry.url
        ));
    }
    Ok(())
}

fn count(dir: &Path, args: &[&str]) -> u64 {
    git_at(dir, 0, args)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

fn object_count(dir: &Path) -> u64 {
    let text = git_at(dir, 0, &["count-objects", "-v"]).unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            l.strip_prefix("count:")
                .or_else(|| l.strip_prefix("in-pack:"))
        })
        .filter_map(|v| v.trim().parse::<u64>().ok())
        .sum()
}

pub fn run_entry(entry: &Entry, work: &Path) -> Result<RepoResult, String> {
    let dir = work.join(&entry.name);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let upstream = dir.join("upstream.git");
    fetch_upstream(entry, &upstream)?;
    let parent = git_at(
        &upstream,
        0,
        &["rev-parse", &format!("{}^", entry.fix_commit)],
    )?;
    if parent != entry.base_commit {
        return Err(format!(
            "{}: base_commit is not the parent of fix_commit (the parent is {parent})",
            entry.name
        ));
    }
    let base_time: i64 = git_at(
        &upstream,
        0,
        &["show", "-s", "--format=%ct", &entry.base_commit],
    )?
    .trim()
    .parse()
    .map_err(|_| format!("{}: cannot read the date of the base commit", entry.name))?;
    let fix_subject = git_at(
        &upstream,
        0,
        &["show", "-s", "--format=%s", &entry.fix_commit],
    )?;

    // The reference fix as a maintainer would hand it over: a plain diff.
    let fix_patch = dir.join("fix.patch");
    let diff = git_at(
        &upstream,
        0,
        &["diff", &entry.base_commit, &entry.fix_commit],
    )?;
    std::fs::write(&fix_patch, format!("{diff}\n")).map_err(|e| e.to_string())?;
    let parsed = crate::patch::parse(diff.as_bytes())
        .map_err(|e| format!("{}: fix patch: {e:?}", entry.name))?;
    let fix_added_lines = parsed.files.iter().map(|f| f.added().count()).sum();

    // The naive workspace: a clone with the parent of the fix checked out.
    let naive = dir.join("naive");
    let sealed = dir.join("sealed");
    let bundle = dir.join("history.bundle");
    let scoring = dir.join("scoring");
    for path in [&naive, &sealed, &scoring] {
        let _ = std::fs::remove_dir_all(path);
    }
    let _ = std::fs::remove_file(&bundle);
    let path_arg = |p: &Path| p.to_string_lossy().into_owned();
    git_at(
        &dir,
        base_time,
        &["clone", "-q", &path_arg(&upstream), &path_arg(&naive)],
    )?;
    git_at(
        &naive,
        base_time,
        &["checkout", "-q", "--detach", &entry.base_commit],
    )?;

    let mut opts = AuditOptions::new(&naive);
    opts.fix_patch = Some(fix_patch.clone());
    opts.fix_commit = Some(entry.fix_commit.clone());
    opts.cutoff = Some(base_time);
    let start = Instant::now();
    let report = audit::run(&opts)?;
    let naive_audit_seconds = start.elapsed().as_secs_f64();
    let strength = |s: Strength| report.findings.iter().filter(|f| f.strength == s).count();
    let mut channels: Vec<(String, usize)> = Vec::new();
    let mut rules: Vec<String> = Vec::new();
    for finding in &report.findings {
        let channel = finding.channel.as_str().to_string();
        match channels.iter_mut().find(|(name, _)| *name == channel) {
            Some(slot) => slot.1 += 1,
            None => channels.push((channel, 1)),
        }
        if !rules.contains(&finding.rule) {
            rules.push(finding.rule.clone());
        }
    }
    let naive_channels = channels
        .iter()
        .map(|(name, n)| format!("{name}={n}"))
        .collect::<Vec<_>>()
        .join(" ");

    // Seal it, verifying against the fix and the cutoff.
    let start = Instant::now();
    let seal_report = seal::run(&SealOptions {
        workspace: naive.clone(),
        out: sealed.clone(),
        bundle: bundle.clone(),
        fix_patch: Some(fix_patch.clone()),
        cutoff: Some(base_time),
        ..SealOptions::default()
    })?;
    let seal_seconds = start.elapsed().as_secs_f64();

    let (sealed_findings, sealed_audit_seconds, sealed_objects, bundle_restores_fix) =
        if seal_report.sealed {
            let mut opts = AuditOptions::new(&sealed);
            opts.fix_patch = Some(fix_patch.clone());
            opts.cutoff = Some(base_time);
            opts.strict = true;
            let start = Instant::now();
            let report = audit::run(&opts)?;
            let seconds = start.elapsed().as_secs_f64();
            // Scoring time: bring the history back into a copy of the copy.
            git_at(
                &dir,
                base_time,
                &["clone", "-q", &path_arg(&sealed), &path_arg(&scoring)],
            )?;
            let restored = git_at(
                &scoring,
                base_time,
                &["fetch", "-q", &path_arg(&bundle), "+refs/*:refs/original/*"],
            )
            .is_ok()
                && git_at(
                    &scoring,
                    base_time,
                    &[
                        "cat-file",
                        "-e",
                        &format!("{}^{{commit}}", entry.fix_commit),
                    ],
                )
                .is_ok();
            (
                report.findings.len(),
                seconds,
                object_count(&sealed),
                restored,
            )
        } else {
            (seal_report.audit.findings.len(), 0.0, 0, false)
        };

    Ok(RepoResult {
        name: entry.name.clone(),
        url: entry.url.clone(),
        license: entry.license.clone(),
        base_commit: entry.base_commit.clone(),
        fix_commit: entry.fix_commit.clone(),
        about: entry.about.clone(),
        fix_subject,
        fix_files: parsed.files.len(),
        fix_added_lines,
        commits: count(&upstream, &["rev-list", "--count", "--all"]),
        commits_after_base: count(
            &upstream,
            &[
                "rev-list",
                "--count",
                "--all",
                &format!("^{}", entry.base_commit),
            ],
        ),
        objects: object_count(&naive),
        naive_definitive: strength(Strength::Definitive),
        naive_strong: strength(Strength::Strong),
        naive_weak: strength(Strength::Weak),
        naive_channels,
        naive_rules: rules,
        naive_audit_seconds,
        seal_seconds,
        sealed: seal_report.sealed,
        sealed_objects,
        sealed_findings,
        sealed_audit_seconds,
        bundle_restores_fix,
    })
}

pub fn run(manifest: &Path, work: &Path, only: Option<&str>) -> Result<Vec<RepoResult>, String> {
    let manifest = load_manifest(manifest)?;
    let mut results = Vec::new();
    for entry in &manifest.repositories {
        if only.is_some_and(|name| name != entry.name) {
            continue;
        }
        results.push(run_entry(entry, work)?);
    }
    Ok(results)
}

pub fn table(results: &[RepoResult]) -> String {
    let short = |id: &str| id.chars().take(10).collect::<String>();
    let mut out = String::new();
    out.push_str("| project | license | fix (base..fix) | fix size | commits (after the base) | objects | naive workspace: definitive / strong / weak | by channel | audit | seal | sealed copy: objects, findings | bundle restores the fix |\n");
    out.push_str("|---|---|---|---|---:|---:|---|---|---:|---:|---|---|\n");
    for r in results {
        out.push_str(&format!(
            "| {} | {} | {} ({}..{}) | {} files, {} added lines | {} ({}) | {} | {} / {} / {} | {} | {:.2} s | {:.2} s | {}, {} | {} |\n",
            r.name,
            r.license,
            r.fix_subject.replace('|', "/"),
            short(&r.base_commit),
            short(&r.fix_commit),
            r.fix_files,
            r.fix_added_lines,
            r.commits,
            r.commits_after_base,
            r.objects,
            r.naive_definitive,
            r.naive_strong,
            r.naive_weak,
            if r.naive_channels.is_empty() {
                "-"
            } else {
                &r.naive_channels
            },
            r.naive_audit_seconds,
            r.seal_seconds,
            if r.sealed {
                r.sealed_objects.to_string()
            } else {
                "not sealed".to_string()
            },
            r.sealed_findings,
            if r.bundle_restores_fix { "yes" } else { "NO" }
        ));
    }
    out
}

/// Default location of the manifest, relative to the current directory.
pub fn default_manifest() -> PathBuf {
    PathBuf::from("bench/manifest.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::fixture::{build_upstream, UpstreamSpec};
    use crate::util::TempDir;

    #[test]
    fn a_local_repository_goes_through_the_whole_check() {
        // The same steps as for a public project, with a local URL.
        let tmp = TempDir::new("repos").unwrap();
        let up = build_upstream(&tmp.path().join("origin.git"), &UpstreamSpec::default()).unwrap();
        let entry = Entry {
            name: "tinydate".into(),
            url: up.dir.to_string_lossy().into_owned(),
            license: "MIT".into(),
            base_commit: up.base.clone(),
            fix_commit: up.fix.clone(),
            about: "leap year rule".into(),
        };
        let result = run_entry(&entry, &tmp.path().join("work")).unwrap();
        assert!(result.naive_definitive >= 2, "{result:?}");
        assert!(result
            .naive_rules
            .iter()
            .any(|r| r == "git.fix-commit-present"));
        assert!(result.naive_channels.contains("git="), "{result:?}");
        assert!(result
            .naive_rules
            .iter()
            .any(|r| r == "git.commit-after-cutoff"));
        assert!(result.sealed, "{result:?}");
        assert_eq!(result.sealed_findings, 0);
        assert!(result.bundle_restores_fix);
        assert!(result.sealed_objects < result.objects);
        assert_eq!(result.fix_files, 2);
        let text = table(&[result]);
        assert_eq!(text.lines().count(), 3);
    }

    #[test]
    fn the_manifest_is_checked() {
        let tmp = TempDir::new("repos").unwrap();
        let path = tmp.path().join("manifest.json");
        std::fs::write(
            &path,
            r#"{"repositories": [{"name": "x", "url": "u", "license": "MIT", "base_commit": "abc", "fix_commit": "def", "about": ""}]}"#,
        )
        .unwrap();
        assert!(load_manifest(&path)
            .unwrap_err()
            .contains("full commit ids"));
        std::fs::write(&path, "{").unwrap();
        assert!(load_manifest(&path).is_err());
        let committed = Path::new(env!("CARGO_MANIFEST_DIR")).join("bench/manifest.json");
        let manifest = load_manifest(&committed).unwrap();
        assert!(manifest.repositories.len() >= 3);
    }
}
