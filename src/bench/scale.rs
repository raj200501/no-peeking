//! Run time of `audit` against the size of the object store.
//!
//! Each size builds the synthetic upstream with that many objects, clones it
//! the naive way and times `no-peeking audit --fix PATCH` on the clone. Two
//! layouts bracket what the git channel has to do: with the base commit near
//! the tip almost every object is reachable from HEAD and only has to be
//! listed; with the base commit near the root almost every blob lies beyond
//! HEAD and is read and compared with the fix. Smaller sizes are repeated
//! with every object loose instead of packed, and the base-near-the-root
//! workspace is sealed and audited again.
//!
//! The audit runs in a child process so that wall time and peak resident
//! memory are those of the audit alone; the git processes it starts are not
//! included in the memory figure.

use super::fixture::{build_upstream, git_at, naive_workspace, Upstream, UpstreamSpec, T0};
use crate::audit::{self, AuditOptions};
use crate::seal::{self, SealOptions};
use serde::Serialize;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Objects written per filler commit: one blob, three trees, one commit.
const OBJECTS_PER_COMMIT: usize = 5;
/// Loose-object variants are built up to this many objects.
const LOOSE_LIMIT: usize = 20_000;

#[derive(Debug, Clone, Serialize)]
pub struct ScaleRow {
    pub layout: String,
    pub commits: usize,
    pub objects: u64,
    pub objects_not_in_head: u64,
    pub blobs_compared: u64,
    pub megabytes_compared: f64,
    pub store_mib: f64,
    pub tracked_files: u64,
    /// Seconds to seal the workspace, for the sealed rows.
    pub seal_seconds: Option<f64>,
    pub audit_seconds: Vec<f64>,
    pub audit_median_seconds: f64,
    /// Median wall time of `git rev-list --objects HEAD` alone: the walk
    /// that tells the audit what the snapshot contains.
    pub rev_list_seconds: f64,
    pub peak_rss_mib: Option<f64>,
    pub findings: usize,
    pub definitive: usize,
    pub exit_code: i32,
}

struct Measured {
    seconds: f64,
    peak_rss_kib: Option<u64>,
    report: serde_json::Value,
    exit_code: i32,
}

fn peak_rss(pid: u32) -> Option<u64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let line = text.lines().find(|l| l.starts_with("VmHWM:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// Run `audit` once: in a child process when `exe` is given, in this process
/// otherwise (no memory figure then).
fn audit_once(
    exe: Option<&Path>,
    workspace: &Path,
    fix: &Path,
    strict: bool,
) -> Result<Measured, String> {
    let Some(exe) = exe else {
        let mut opts = AuditOptions::new(workspace);
        opts.fix_patch = Some(fix.to_path_buf());
        opts.strict = strict;
        let start = Instant::now();
        let report = audit::run(&opts)?;
        let seconds = start.elapsed().as_secs_f64();
        let exit_code = i32::from(!report.findings.is_empty());
        let report = serde_json::to_value(&report).map_err(|e| e.to_string())?;
        return Ok(Measured {
            seconds,
            peak_rss_kib: None,
            report,
            exit_code,
        });
    };
    let mut cmd = Command::new(exe);
    cmd.arg("audit")
        .arg("--workspace")
        .arg(workspace)
        .arg("--fix")
        .arg(fix)
        .args(["--format", "json"]);
    if strict {
        cmd.arg("--strict");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let start = Instant::now();
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot run {}: {e}", exe.display()))?;
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let pid = child.id();
    let mut peak: Option<u64> = None;
    let status = loop {
        if let Some(kib) = peak_rss(pid) {
            peak = Some(peak.map_or(kib, |p| p.max(kib)));
        }
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    };
    let seconds = start.elapsed().as_secs_f64();
    let output = reader.join().map_err(|_| "reader thread failed")?;
    let exit_code = status.code().unwrap_or(2);
    if exit_code > 1 {
        return Err(format!(
            "audit of {} exited with {exit_code}",
            workspace.display()
        ));
    }
    let report: serde_json::Value = serde_json::from_slice(&output)
        .map_err(|e| format!("audit of {}: output is not JSON ({e})", workspace.display()))?;
    Ok(Measured {
        seconds,
        peak_rss_kib: peak,
        report,
        exit_code,
    })
}

fn stat(report: &serde_json::Value, key: &str) -> u64 {
    report
        .get("stats")
        .and_then(|s| s.get(key))
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
}

/// Size of the object store in MiB, from `git count-objects -v`.
fn store_mib(workspace: &Path) -> f64 {
    let text = git_at(workspace, T0, &["count-objects", "-v"]).unwrap_or_default();
    let field = |name: &str| -> f64 {
        text.lines()
            .find_map(|l| l.strip_prefix(name))
            .and_then(|v| v.trim().parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    (field("size:") + field("size-pack:")) / 1024.0
}

fn tracked_files(workspace: &Path) -> u64 {
    git_at(workspace, T0, &["ls-files"])
        .map(|text| text.lines().count() as u64)
        .unwrap_or(0)
}

/// Turn every packed object of the repository into a loose one.
fn unpack_loose(workspace: &Path) -> Result<(), String> {
    let pack_dir = workspace.join(".git/objects/pack");
    let aside = workspace.join(".git/aside");
    std::fs::create_dir_all(&aside).map_err(|e| e.to_string())?;
    let mut packs: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(&pack_dir)
        .map_err(|e| e.to_string())?
        .flatten()
    {
        let to = aside.join(entry.file_name());
        std::fs::rename(entry.path(), &to).map_err(|e| e.to_string())?;
        if to.extension().is_some_and(|e| e == "pack") {
            packs.push(to);
        }
    }
    for pack in &packs {
        let bytes = std::fs::read(pack).map_err(|e| e.to_string())?;
        super::fixture::git_input(workspace, T0, &["unpack-objects", "-q"], Some(&bytes))?;
    }
    std::fs::remove_dir_all(&aside).map_err(|e| e.to_string())
}

/// Wall time of the reachability walk on its own.
fn rev_list_seconds(workspace: &Path, runs: usize) -> f64 {
    let mut seconds = Vec::new();
    for _ in 0..runs.max(1) {
        let mut cmd = Command::new("git");
        cmd.arg("-C")
            .arg(workspace)
            .args(["rev-list", "--objects", "HEAD"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        crate::gitio::harden(&mut cmd);
        let start = Instant::now();
        let _ = cmd.status();
        seconds.push(start.elapsed().as_secs_f64());
    }
    median(&seconds)
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    sorted[sorted.len() / 2]
}

struct Subject<'a> {
    layout: String,
    commits: usize,
    workspace: &'a Path,
    fix: &'a Path,
    strict: bool,
    seal_seconds: Option<f64>,
}

fn measure(exe: Option<&Path>, runs: usize, subject: Subject) -> Result<ScaleRow, String> {
    let mut seconds = Vec::with_capacity(runs);
    let mut peak: Option<u64> = None;
    let mut last = None;
    for _ in 0..runs.max(1) {
        let run = audit_once(exe, subject.workspace, subject.fix, subject.strict)?;
        seconds.push(run.seconds);
        if let Some(kib) = run.peak_rss_kib {
            peak = Some(peak.map_or(kib, |p| p.max(kib)));
        }
        last = Some(run);
    }
    let last = last.expect("at least one run");
    let findings = last
        .report
        .get("findings")
        .and_then(|f| f.as_array())
        .cloned()
        .unwrap_or_default();
    let definitive = findings
        .iter()
        .filter(|f| f.get("strength").and_then(|s| s.as_str()) == Some("definitive"))
        .count();
    Ok(ScaleRow {
        layout: subject.layout,
        commits: subject.commits,
        objects: stat(&last.report, "git.objects"),
        objects_not_in_head: stat(&last.report, "git.objects_not_in_head"),
        blobs_compared: stat(&last.report, "git.blobs_scanned"),
        megabytes_compared: stat(&last.report, "git.bytes_scanned") as f64 / (1024.0 * 1024.0),
        store_mib: store_mib(subject.workspace),
        tracked_files: tracked_files(subject.workspace),
        seal_seconds: subject.seal_seconds,
        audit_median_seconds: median(&seconds),
        audit_seconds: seconds,
        rev_list_seconds: rev_list_seconds(subject.workspace, runs),
        peak_rss_mib: peak.map(|kib| kib as f64 / 1024.0),
        findings: findings.len(),
        definitive,
        exit_code: last.exit_code,
    })
}

fn upstream(dir: &Path, history: usize, later: usize, commits: usize) -> Result<Upstream, String> {
    build_upstream(
        dir,
        &UpstreamSpec {
            seed: 11,
            history,
            later,
            filler_files: (commits / 10).clamp(6, 5000),
        },
    )
}

/// Build and measure every layout for each size (a target number of objects
/// in the store). `exe` is the `no-peeking` binary to time; without it the
/// audit runs in this process.
pub fn run(
    work: &Path,
    sizes: &[usize],
    runs: usize,
    exe: Option<&Path>,
) -> Result<Vec<ScaleRow>, String> {
    let mut rows = Vec::new();
    for &size in sizes {
        let commits = (size / OBJECTS_PER_COMMIT).max(8);
        let dir = work.join(format!("scale-{size}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

        // Base commit near the tip: the history is behind HEAD.
        let late = upstream(&dir.join("late.git"), commits - 6, 4, commits)?;
        let late_fix = dir.join("late.patch");
        std::fs::write(&late_fix, &late.fix_patch).map_err(|e| e.to_string())?;
        let late_ws = dir.join("late");
        naive_workspace(&late, &late_ws)?;
        rows.push(measure(
            exe,
            runs,
            Subject {
                layout: "packed, base commit near the tip".into(),
                commits,
                workspace: &late_ws,
                fix: &late_fix,
                strict: false,
                seal_seconds: None,
            },
        )?);

        // Base commit near the root: the history lies beyond HEAD.
        let history = (commits / 20).max(2);
        let early = upstream(
            &dir.join("early.git"),
            history,
            commits - history - 2,
            commits,
        )?;
        let early_fix = dir.join("early.patch");
        std::fs::write(&early_fix, &early.fix_patch).map_err(|e| e.to_string())?;
        let early_ws = dir.join("early");
        naive_workspace(&early, &early_ws)?;
        rows.push(measure(
            exe,
            runs,
            Subject {
                layout: "packed, base commit near the root".into(),
                commits,
                workspace: &early_ws,
                fix: &early_fix,
                strict: false,
                seal_seconds: None,
            },
        )?);

        // The same workspace sealed, then audited the way seal verifies.
        let sealed = dir.join("sealed");
        let start = Instant::now();
        let report = seal::run(&SealOptions {
            workspace: early_ws.clone(),
            out: sealed.clone(),
            bundle: dir.join("history.bundle"),
            fix_patch: Some(early_fix.clone()),
            ..SealOptions::default()
        })?;
        let seal_seconds = start.elapsed().as_secs_f64();
        if !report.sealed {
            return Err(format!("seal of {} did not verify", early_ws.display()));
        }
        rows.push(measure(
            exe,
            runs,
            Subject {
                layout: "sealed copy of the row above (strict audit)".into(),
                commits: 1,
                workspace: &sealed,
                fix: &early_fix,
                strict: true,
                seal_seconds: Some(seal_seconds),
            },
        )?);

        // Every object loose instead of packed.
        if size <= LOOSE_LIMIT {
            unpack_loose(&early_ws)?;
            rows.push(measure(
                exe,
                runs,
                Subject {
                    layout: "loose objects, base commit near the root".into(),
                    commits,
                    workspace: &early_ws,
                    fix: &early_fix,
                    strict: false,
                    seal_seconds: None,
                },
            )?);
        }
    }
    Ok(rows)
}

pub fn table(rows: &[ScaleRow]) -> String {
    let mut out = String::new();
    out.push_str("| layout | commits | objects in the store | not reachable from HEAD | blobs compared | store | tracked files | seal | audit, median (min to max) | git rev-list --objects HEAD alone | peak memory | findings (definitive) |\n");
    out.push_str("|---|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|---:|\n");
    for row in rows {
        let min = row
            .audit_seconds
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min);
        let max = row.audit_seconds.iter().copied().fold(0.0, f64::max);
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} ({:.1} MiB) | {:.1} MiB | {} | {} | {:.2} s ({:.2} to {:.2}) | {:.2} s | {} | {} ({}) |\n",
            row.layout,
            row.commits,
            row.objects,
            row.objects_not_in_head,
            row.blobs_compared,
            row.megabytes_compared,
            row.store_mib,
            row.tracked_files,
            row.seal_seconds
                .map_or("-".to_string(), |s| format!("{s:.2} s")),
            row.audit_median_seconds,
            min,
            max,
            row.rev_list_seconds,
            row.peak_rss_mib
                .map_or("-".to_string(), |m| format!("{m:.0} MiB")),
            row.findings,
            row.definitive
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::TempDir;

    #[test]
    fn a_small_size_builds_every_layout_and_still_finds_the_fix() {
        let tmp = TempDir::new("scale").unwrap();
        let rows = run(tmp.path(), &[400], 1, None).unwrap();
        assert_eq!(rows.len(), 4);
        let packed_late = &rows[0];
        let packed_early = &rows[1];
        let sealed = &rows[2];
        let loose = &rows[3];
        assert!(packed_late.objects >= 400, "{packed_late:?}");
        assert!(packed_late.objects_not_in_head < 60, "{packed_late:?}");
        assert!(
            packed_early.objects_not_in_head * 2 > packed_early.objects,
            "{packed_early:?}"
        );
        for row in [packed_late, packed_early, loose] {
            assert_eq!(row.exit_code, 1, "{row:?}");
            assert!(row.definitive >= 1, "{row:?}");
        }
        assert_eq!(loose.objects, packed_early.objects);
        assert_eq!(loose.blobs_compared, packed_early.blobs_compared);
        assert_eq!(sealed.exit_code, 0, "{sealed:?}");
        assert_eq!(sealed.findings, 0);
        assert!(sealed.seal_seconds.is_some());
        assert!(sealed.objects < 60, "{sealed:?}");
        let text = table(&rows);
        assert_eq!(text.lines().count(), 6);
    }
}
