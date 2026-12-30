//! The time channel: files, archives and package metadata dated after the
//! cutoff.
//!
//! A date after the cutoff does not show the fix; it shows that something in
//! the workspace is newer than the task snapshot is supposed to be. Every
//! finding of this channel is therefore weak, and the channel only runs when
//! `--cutoff` is given. Three sources are read:
//!
//! * modification times of files that no repository tracks (a tracked file
//!   has the time of its checkout, which says nothing);
//! * the newest member time of each archive (wheels, sdists, crates, module
//!   zips, npm tarballs);
//! * package metadata that records a date: Go module `.info` files and the
//!   entries of an npm cache index.
//!
//! Findings are grouped per location so that a site-packages directory
//! installed after the cutoff is one line, not ten thousand.

use super::files::location_of;
use super::walk::Entry;
use super::{Ctx, Sink};
use crate::archive;
use crate::model::{Channel, Evidence, Finding, Strength};
use crate::paths::classify_path;
use crate::util::{format_utc, parse_time, shell_quote};
use std::collections::BTreeMap;

/// Zip member times are local times without a zone; a member must be more
/// than a day past the cutoff before it counts.
const ZIP_SLACK: i64 = 86_400;

/// Metadata files are small; anything larger is not read.
const MAX_METADATA_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Default)]
struct Group {
    count: u64,
    newest: Option<(i64, String)>,
}

impl Group {
    fn add(&mut self, time: i64, what: String) {
        self.count += 1;
        if self.newest.as_ref().map_or(true, |(t, _)| time > *t) {
            self.newest = Some((time, what));
        }
    }
}

/// The directory a dated file is reported under: the top of its cache,
/// installed-package or vendor directory when it is in one, otherwise the
/// first component of its path.
fn group_root(entry: &Entry) -> String {
    let absolute = entry.display.starts_with('/');
    let parts: Vec<&str> = entry.display.split('/').filter(|p| !p.is_empty()).collect();
    if let Some(kind) = entry.kind {
        // The shortest directory that is of this kind itself (node_modules)
        // or whose files are (build).
        for end in 1..parts.len() {
            let mut prefix = parts[..end].join("/");
            if absolute {
                prefix.insert(0, '/');
            }
            if classify_path(&prefix) == Some(kind)
                || classify_path(&format!("{prefix}/_")) == Some(kind)
            {
                return prefix;
            }
        }
    }
    if entry.root == 0 {
        return parts.first().copied().unwrap_or("").to_string();
    }
    // Under an included directory: that directory plus the first component
    // below it.
    let first = entry.rel.split('/').next().unwrap_or("");
    match entry.display.strip_suffix(entry.rel.as_str()) {
        Some(root) if !first.is_empty() => format!("{root}{first}"),
        _ => entry.display.clone(),
    }
}

fn go_module_info(entry: &Entry) -> Option<(String, i64)> {
    let path = &entry.display;
    if !(path.ends_with(".info") && path.contains("/@v/") && path.contains("cache/download/")) {
        return None;
    }
    let text = std::fs::read(&entry.path).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&text).ok()?;
    let time = parse_time(value.get("Time")?.as_str()?).ok()?;
    let version = value
        .get("Version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Some((version, time))
}

fn npm_index_entries(entry: &Entry) -> Vec<(String, i64)> {
    if !entry.display.contains("_cacache/index-v5/") {
        return Vec::new();
    }
    let Ok(text) = std::fs::read(&entry.path) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&text);
    let mut out = Vec::new();
    for line in text.lines() {
        let Some((_, json)) = line.split_once('\t') else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
            continue;
        };
        let (Some(key), Some(millis)) = (
            value.get("key").and_then(|k| k.as_str()),
            value.get("time").and_then(|t| t.as_i64()),
        ) else {
            continue;
        };
        out.push((key.to_string(), millis / 1000));
    }
    out
}

pub fn run(ctx: &Ctx, sink: &mut Sink) -> Result<(), String> {
    let Some(cutoff) = ctx.cutoff else {
        return Ok(());
    };
    let when = |time: i64| format!("{}; cutoff {}", format_utc(time), format_utc(cutoff));
    let mut late_files: BTreeMap<String, Group> = BTreeMap::new();
    let mut npm: BTreeMap<String, Group> = BTreeMap::new();
    for entry in &ctx.tree.entries {
        if !entry.tracked && entry.mtime > cutoff {
            late_files
                .entry(group_root(entry))
                .or_default()
                .add(entry.mtime, entry.display.clone());
        }
        if entry.size > MAX_METADATA_BYTES {
            continue;
        }
        if let Some((version, time)) = go_module_info(entry) {
            if time > cutoff {
                sink.push(Finding {
                    rule: "time.package-after-cutoff".into(),
                    channel: Channel::Time,
                    strength: Strength::Weak,
                    location: location_of(entry, None),
                    path: Some(entry.display.clone()),
                    message: format!("Go module version {version} is dated after the cutoff"),
                    evidence: Evidence::date(format!("module time {}", when(time))),
                    verify: Some(format!(
                        "cat {}",
                        shell_quote(&entry.path.to_string_lossy())
                    )),
                });
            }
        }
        for (key, time) in npm_index_entries(entry) {
            if time > cutoff {
                npm.entry(group_root(entry)).or_default().add(time, key);
            }
        }
    }
    for (root, group) in late_files {
        let Some((time, newest)) = group.newest else {
            continue;
        };
        sink.push(Finding {
            rule: "time.file-after-cutoff".into(),
            channel: Channel::Time,
            strength: Strength::Weak,
            location: format!("{root} ({} file(s))", group.count),
            path: Some(root.clone()),
            message: format!(
                "{} untracked file(s) under {root} were modified after the cutoff",
                group.count
            ),
            evidence: Evidence::date(format!("newest: {newest} at {}", when(time))),
            verify: Some(format!(
                "find {} -type f -newermt {}",
                shell_quote(&root),
                shell_quote(&format_utc(cutoff))
            )),
        });
    }
    for (root, group) in npm {
        let Some((time, newest)) = group.newest else {
            continue;
        };
        sink.push(Finding {
            rule: "time.package-after-cutoff".into(),
            channel: Channel::Time,
            strength: Strength::Weak,
            location: format!("{root} ({} cache entr(ies))", group.count),
            path: Some(root.clone()),
            message: format!(
                "{} npm cache entr(ies) were stored after the cutoff",
                group.count
            ),
            evidence: Evidence::date(format!("newest: {newest} at {}", when(time))),
            verify: Some(format!("ls -la {}", shell_quote(&root))),
        });
    }
    let mut late_archives: BTreeMap<String, Group> = BTreeMap::new();
    for seen in &ctx.scan.archives {
        let Some((time, member)) = &seen.newest else {
            continue;
        };
        let slack = if seen.kind == archive::Kind::Zip {
            ZIP_SLACK
        } else {
            0
        };
        if *time > cutoff + slack {
            let entry = &ctx.tree.entries[seen.entry];
            let root = if entry.kind.is_some_and(|k| k.is_cache()) {
                group_root(entry)
            } else {
                entry.display.clone()
            };
            late_archives
                .entry(root)
                .or_default()
                .add(*time, format!("{}!{member}", entry.display));
        }
    }
    for (root, group) in late_archives {
        let Some((time, newest)) = group.newest else {
            continue;
        };
        sink.push(Finding {
            rule: "time.archive-after-cutoff".into(),
            channel: Channel::Time,
            strength: Strength::Weak,
            location: format!("{root} ({} archive(s))", group.count),
            path: Some(root.clone()),
            message: format!(
                "{} archive(s) under {root} hold members dated after the cutoff",
                group.count
            ),
            evidence: Evidence::date(format!("newest member: {newest} at {}", when(time))),
            verify: Some(format!("ls -la {}", shell_quote(&root))),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::archive;
    use crate::audit::{self, AuditOptions};
    use crate::bench::fixture::write_file;
    use crate::model::{AuditReport, Channel};
    use crate::util::TempDir;
    use std::path::Path;

    const CUTOFF: i64 = 1_700_000_000;

    fn audit(ws: &Path, cutoff: Option<i64>) -> AuditReport {
        let mut opts = AuditOptions::new(ws);
        opts.cutoff = cutoff;
        audit::run(&opts).unwrap()
    }

    fn time_rules(report: &AuditReport) -> Vec<(String, String)> {
        report
            .findings
            .iter()
            .filter(|f| f.channel == Channel::Time)
            .map(|f| (f.rule.clone(), f.location.clone()))
            .collect()
    }

    #[test]
    fn late_files_are_grouped_per_location() {
        let tmp = TempDir::new("time").unwrap();
        let ws = tmp.path().join("ws");
        write_file(&ws, "src/a.py", b"x = 1\n", CUTOFF - 100).unwrap();
        for name in ["one.py", "two.py", "sub/three.py"] {
            write_file(
                &ws,
                &format!(".venv/lib/python3.12/site-packages/pkg/{name}"),
                b"y = 2\n",
                CUTOFF + 500,
            )
            .unwrap();
        }
        write_file(&ws, "notes.txt", b"later\n", CUTOFF + 9).unwrap();
        let report = audit(&ws, Some(CUTOFF));
        assert_eq!(
            time_rules(&report),
            vec![
                (
                    "time.file-after-cutoff".to_string(),
                    ".venv/lib/python3.12/site-packages (3 file(s))".to_string()
                ),
                (
                    "time.file-after-cutoff".to_string(),
                    "notes.txt (1 file(s))".to_string()
                ),
            ]
        );
        assert!(report
            .findings
            .iter()
            .all(|f| f.strength == crate::model::Strength::Weak));
        assert!(audit(&ws, None).clean);
        assert!(audit(&ws, Some(CUTOFF + 1000)).clean);
    }

    #[test]
    fn archive_member_dates_and_go_module_metadata_are_read() {
        let tmp = TempDir::new("time-meta").unwrap();
        let ws = tmp.path().join("ws");
        let old = CUTOFF - 1000;
        let late = CUTOFF + 3 * 86_400;
        let wheel = archive::write::zip(&[("pkg/a.py", b"x = 1\n")], late, true);
        write_file(&ws, "wheelhouse/pkg-2.0-py3-none-any.whl", &wheel, old).unwrap();
        let early = archive::write::tar_gz(&[("pkg-1.0/a.py", b"x = 1\n")], old);
        write_file(&ws, "wheelhouse/pkg-1.0.tar.gz", &early, old).unwrap();
        // Within the one-day margin for zip times: not reported.
        let near = archive::write::zip(&[("pkg/a.py", b"x = 1\n")], CUTOFF + 3600, true);
        write_file(&ws, "wheelhouse/pkg-1.9-py3-none-any.whl", &near, old).unwrap();
        write_file(
            &ws,
            "go/pkg/mod/cache/download/example.com/tinydate/@v/v1.5.0.info",
            format!(
                "{{\"Version\":\"v1.5.0\",\"Time\":\"{}\"}}",
                crate::util::format_utc(late)
            )
            .as_bytes(),
            old,
        )
        .unwrap();
        write_file(
            &ws,
            "go/pkg/mod/cache/download/example.com/tinydate/@v/v1.4.0.info",
            format!(
                "{{\"Version\":\"v1.4.0\",\"Time\":\"{}\"}}",
                crate::util::format_utc(old)
            )
            .as_bytes(),
            old,
        )
        .unwrap();
        let report = audit(&ws, Some(CUTOFF));
        let rules = time_rules(&report);
        assert_eq!(rules.len(), 2, "{}", report.to_text());
        assert_eq!(rules[0].0, "time.archive-after-cutoff");
        assert_eq!(rules[0].1, "wheelhouse (1 archive(s))");
        assert_eq!(rules[1].0, "time.package-after-cutoff");
        assert!(rules[1].1.contains("v1.5.0.info"));
    }

    #[test]
    fn npm_cache_index_times_are_read() {
        let tmp = TempDir::new("time-npm").unwrap();
        let ws = tmp.path().join("ws");
        let old = CUTOFF - 1000;
        let line = |name: &str, time: i64| {
            format!(
                "0123abcd\t{{\"key\":\"make-fetch-happen:request-cache:https://registry.example/{name}\",\"integrity\":\"sha512-x\",\"time\":{}}}\n",
                time * 1000
            )
        };
        let index = format!(
            "{}{}",
            line("tinydate/-/tinydate-1.4.0.tgz", old),
            line("tinydate/-/tinydate-1.5.0.tgz", CUTOFF + 50)
        );
        write_file(
            &ws,
            ".npm/_cacache/index-v5/ab/cd/ef01",
            index.as_bytes(),
            old,
        )
        .unwrap();
        let report = audit(&ws, Some(CUTOFF));
        let rules = time_rules(&report);
        assert_eq!(rules.len(), 1, "{}", report.to_text());
        assert_eq!(rules[0].0, "time.package-after-cutoff");
        assert_eq!(rules[0].1, ".npm (1 cache entr(ies))");
        assert!(report.findings[0]
            .evidence
            .detail
            .as_ref()
            .unwrap()
            .contains("tinydate-1.5.0.tgz"));
    }
}
