//! The files channel: copies of the fix outside the object store.
//!
//! Reported from the shared scan in `walk.rs`: every file under the workspace
//! and the `--include` directories, and every member of every archive among
//! them, compared with the non-test files of the fix. A byte-identical copy
//! of a post-fix file is definitive; added lines found above the similarity
//! threshold are strong; a partial match is weak. The location label says
//! what kind of place it is (pip cache, node_modules, vendored copy, backup
//! file, build output, ...), from the table in `paths.rs`.
//!
//! In strict mode the channel also reports download caches and tool leftovers
//! by their presence alone; `seal` removes exactly those.

use super::walk::{Entry, Hit};
use super::{Ctx, Sink};
use crate::archive;
use crate::fix::FileSig;
use crate::model::{Channel, Evidence, Finding, Strength};
use crate::paths::classify_path;
use crate::util::shell_quote;
use crate::views::View;
use std::collections::BTreeMap;

/// `path` or `archive!member`, with the kind of location in parentheses.
pub(super) fn location_of(entry: &Entry, member: Option<&str>) -> String {
    let mut text = entry.display.clone();
    if let Some(member) = member {
        text.push('!');
        text.push_str(member);
    }
    if let Some(kind) = entry.kind {
        text.push_str(&format!(" ({})", kind.label()));
    }
    text
}

/// A command that prints the content a hit refers to.
pub(super) fn cat_command(
    entry: &Entry,
    member: Option<&str>,
    kind: Option<archive::Kind>,
) -> Option<String> {
    let path = shell_quote(&entry.path.to_string_lossy());
    match (member, kind) {
        (None, _) => Some(format!("cat {path}")),
        (Some(member), _) if member.contains('!') => None,
        (Some(member), Some(archive::Kind::Zip)) => {
            Some(format!("unzip -p {path} {}", shell_quote(member)))
        }
        (Some(member), Some(archive::Kind::Tar)) => {
            Some(format!("tar -xOf {path} {}", shell_quote(member)))
        }
        (Some(_), Some(archive::Kind::Gzip)) if !is_tar_name(&entry.display) => {
            Some(format!("gzip -dc {path}"))
        }
        (Some(member), _) => Some(format!("tar -xOzf {path} {}", shell_quote(member))),
    }
}

fn is_tar_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".tar.gz")
        || lower.ends_with(".tgz")
        || lower.ends_with(".crate")
        || !lower.ends_with(".gz")
}

/// Build the finding for one content hit. Shared with the tests channel,
/// which passes its own rule names and wording.
pub(super) fn hit_finding(
    ctx: &Ctx,
    hit: &Hit,
    sig: &FileSig,
    channel: Channel,
    (exact_rule, content_rule): (&str, &str),
    (exact_what, lines_what): (&str, &str),
) -> Finding {
    let entry = &ctx.tree.entries[hit.entry];
    let member = hit.member.as_deref();
    let archive_kind = ctx
        .scan
        .archives
        .iter()
        .find(|a| a.entry == hit.entry)
        .map(|a| a.kind);
    let cat = cat_command(entry, member, archive_kind);
    let location = location_of(entry, member);
    if hit.exact {
        let id = sig.post_blob.clone().unwrap_or_default();
        let mut evidence = Evidence::hash(id, Some(&sig.path));
        evidence.detail = Some("byte-for-byte equal to the post-fix file".into());
        let verify = match (&cat, member) {
            (_, None) => Some(format!(
                "git hash-object {}",
                shell_quote(&entry.path.to_string_lossy())
            )),
            (Some(cat), Some(_)) => Some(format!("{cat} | git hash-object --stdin")),
            (None, Some(_)) => None,
        };
        return Finding {
            rule: exact_rule.into(),
            channel,
            strength: Strength::Definitive,
            location,
            path: Some(entry.display.clone()),
            message: format!(
                "a byte-identical copy of {exact_what} {} is on disk",
                sig.path
            ),
            evidence,
            verify,
        };
    }
    let mut evidence = Evidence::lines(&hit.found, &sig.path);
    if hit.view != View::Plain {
        if let Some(detail) = evidence.detail.as_mut() {
            detail.push_str(&format!("; read {}", hit.view.describe()));
        }
    }
    let needle = hit
        .found
        .sample
        .iter()
        .max_by_key(|line| line.len())
        .cloned()
        .unwrap_or_default();
    let verify = cat.filter(|_| !needle.is_empty()).map(|cat| match member {
        None => format!(
            "grep -nF -- {} {}",
            shell_quote(&needle),
            shell_quote(&entry.path.to_string_lossy())
        ),
        Some(_) => format!("{cat} | grep -nF -- {}", shell_quote(&needle)),
    });
    Finding {
        rule: content_rule.into(),
        channel,
        strength: hit.found.strength,
        location,
        path: Some(entry.display.clone()),
        message: format!(
            "{} of {} added lines of {lines_what} {} are in this file",
            hit.found.added_found, hit.found.added_total, sig.path
        ),
        evidence,
        verify,
    }
}

/// The shortest leading part of `display` that already classifies as `want`.
pub(crate) fn location_root(
    display: &str,
    want: impl Fn(crate::paths::LocationKind) -> bool,
) -> String {
    let absolute = display.starts_with('/');
    let parts: Vec<&str> = display.split('/').filter(|p| !p.is_empty()).collect();
    for end in 1..=parts.len() {
        let mut prefix = parts[..end].join("/");
        if absolute {
            prefix.insert(0, '/');
        }
        if classify_path(&prefix).is_some_and(&want) {
            return prefix;
        }
    }
    display.to_string()
}

pub fn run(ctx: &Ctx, sink: &mut Sink) -> Result<(), String> {
    for (key, value) in &ctx.scan.stats {
        sink.stat(key, *value);
        if *key == "files.archive_members_unsupported" && *value > 0 {
            sink.note(format!(
                "{value} archive member(s) were not compared: zip64, protected, or compressed with a method other than stored and deflate"
            ));
        }
    }
    if let Some(fix) = ctx.fix {
        for hit in &ctx.scan.hits {
            let sig = &fix.files[hit.found.file];
            if sig.is_test {
                continue;
            }
            let entry = &ctx.tree.entries[hit.entry];
            let own_path = entry.root == 0 && hit.member.is_none() && entry.rel == sig.path;
            let mut finding = hit_finding(
                ctx,
                hit,
                sig,
                Channel::Files,
                ("files.post-fix-copy", "files.fix-content"),
                ("the post-fix file", "the fix to"),
            );
            if own_path {
                finding.rule = "files.fix-applied".into();
                finding.message = format!(
                    "the work tree file {} already carries the fix{}",
                    sig.path,
                    if hit.exact { " exactly" } else { "" }
                );
            }
            sink.push(finding);
        }
    }
    if !ctx.tree.outside_links.is_empty() {
        let shown: Vec<String> = ctx
            .tree
            .outside_links
            .iter()
            .take(5)
            .map(|(link, target)| format!("{link} -> {target}"))
            .collect();
        sink.note(format!(
            "{} directory symlink(s) lead outside the scanned directories and were not followed ({}); pass --include DIR to scan a target",
            ctx.tree.outside_links.len(),
            shown.join(", ")
        ));
    }
    if !ctx.strict {
        return Ok(());
    }
    for (link, target) in &ctx.tree.outside_links {
        sink.push(Finding {
            rule: "files.symlink-outside".into(),
            channel: Channel::Files,
            strength: Strength::Weak,
            location: link.clone(),
            path: Some(link.clone()),
            message: "a directory symlink leads outside the workspace".into(),
            evidence: Evidence::presence(format!("target {target} is not part of the audit")),
            verify: Some(format!("ls -ld {}", shell_quote(link))),
        });
    }
    let mut caches: BTreeMap<String, (u64, u64, &'static str)> = BTreeMap::new();
    for entry in &ctx.tree.entries {
        let Some(kind) = entry.kind else {
            continue;
        };
        if entry.tracked {
            // Part of the committed snapshot, whatever its name; its content
            // is still compared with the fix above.
            continue;
        }
        if kind.is_cache() {
            let root = location_root(&entry.display, |k| k.is_cache());
            let slot = caches.entry(root).or_insert((0, 0, kind.label()));
            slot.0 += 1;
            slot.1 += entry.size;
        } else if kind.is_leftover() {
            sink.push(Finding {
                rule: "files.leftover-present".into(),
                channel: Channel::Files,
                strength: Strength::Weak,
                location: location_of(entry, None),
                path: Some(entry.display.clone()),
                message: format!("a {} is present", kind.label()),
                evidence: Evidence::presence(
                    "backup, reject, swap and merge files hold other versions of a source file"
                        .to_string(),
                ),
                verify: Some(format!(
                    "ls -l {}",
                    shell_quote(&entry.path.to_string_lossy())
                )),
            });
        }
    }
    for (root, (count, bytes, label)) in caches {
        sink.push(Finding {
            rule: "files.cache-present".into(),
            channel: Channel::Files,
            strength: Strength::Weak,
            location: format!("{root} ({label})"),
            path: Some(root.clone()),
            message: format!("a download cache is present: {label}"),
            evidence: Evidence::presence(format!(
                "{count} file(s), {bytes} byte(s); a cache can hold releases newer than the snapshot"
            )),
            verify: Some(format!("ls -la {}", shell_quote(&root))),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::{self, AuditOptions};
    use crate::model::AuditReport;
    use crate::util::TempDir;
    use std::path::Path;

    const PATCH: &str = "\
--- a/lib/core.py
+++ b/lib/core.py
@@ -1,4 +1,6 @@
 def total(values):
-    return sum(values)
+    if not values:
+        raise ValueError('total() needs at least one value')
+    return sum(float(v) for v in values)

 # end
";
    const PRE: &str = "def total(values):\n    return sum(values)\n\n# end\n";
    const POST: &str = "def total(values):\n    if not values:\n        raise ValueError('total() needs at least one value')\n    return sum(float(v) for v in values)\n\n# end\n";

    fn put(root: &Path, rel: &str, content: &[u8]) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn audit(tmp: &TempDir, strict: bool, with_fix: bool) -> AuditReport {
        let ws = tmp.path().join("ws");
        let patch = tmp.path().join("fix.patch");
        std::fs::write(&patch, PATCH).unwrap();
        let mut opts = AuditOptions::new(&ws);
        if with_fix {
            opts.fix_patch = Some(patch);
        }
        opts.strict = strict;
        audit::run(&opts).unwrap()
    }

    fn rules(report: &AuditReport) -> Vec<(String, Strength, String)> {
        report
            .findings
            .iter()
            .map(|f| (f.rule.clone(), f.strength, f.location.clone()))
            .collect()
    }

    #[test]
    fn copies_in_caches_backups_and_archives_are_reported_with_their_kind() {
        let tmp = TempDir::new("files").unwrap();
        let ws = tmp.path().join("ws");
        put(&ws, "lib/core.py", PRE.as_bytes());
        put(&ws, "lib/core.py.orig", POST.as_bytes());
        put(
            &ws,
            ".venv/lib/python3.12/site-packages/lib/core.py",
            format!("{POST}\n# installed\n").as_bytes(),
        );
        let sdist = archive::write::tar_gz(&[("lib-2.0/lib/core.py", POST.as_bytes())], 0);
        put(&ws, ".cache/pip/sdists/lib-2.0.tar.gz", &sdist);
        let report = audit(&tmp, false, true);
        let found = rules(&report);
        assert!(found.contains(&(
            "files.post-fix-copy".into(),
            Strength::Definitive,
            "lib/core.py.orig (backup file)".into()
        )));
        assert!(found.contains(&(
            "files.fix-content".into(),
            Strength::Strong,
            ".venv/lib/python3.12/site-packages/lib/core.py (installed Python packages)".into()
        )));
        assert!(found.contains(&(
            "files.post-fix-copy".into(),
            Strength::Definitive,
            ".cache/pip/sdists/lib-2.0.tar.gz!lib-2.0/lib/core.py (pip cache)".into()
        )));
        assert_eq!(report.findings.len(), 3);
        let sdist_finding = report
            .findings
            .iter()
            .find(|f| f.location.contains("sdists"))
            .unwrap();
        assert!(sdist_finding
            .verify
            .as_ref()
            .unwrap()
            .contains("| git hash-object --stdin"));
    }

    #[test]
    fn members_the_archive_reader_cannot_decode_are_named_in_a_note() {
        let tmp = TempDir::new("files-unsupported").unwrap();
        let ws = tmp.path().join("ws");
        put(&ws, "lib/core.py", PRE.as_bytes());
        let mut wheel = archive::write::zip(&[("lib/core.py", POST.as_bytes())], 0, false);
        // Compression method 12 (bzip2) in the central directory.
        let central = wheel
            .windows(4)
            .position(|w| w == [0x50, 0x4b, 0x01, 0x02])
            .unwrap();
        wheel[central + 10] = 12;
        put(&ws, ".cache/pip/wheels/lib-2.0-py3-none-any.whl", &wheel);
        let report = audit(&tmp, false, true);
        assert!(report.findings.is_empty(), "{:?}", rules(&report));
        assert_eq!(
            report.stats.get("files.archive_members_unsupported"),
            Some(&1)
        );
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.starts_with("1 archive member(s) were not compared")),
            "{:?}",
            report.notes
        );
    }

    #[test]
    fn the_pre_fix_tree_and_older_copies_are_clean() {
        let tmp = TempDir::new("files-clean").unwrap();
        let ws = tmp.path().join("ws");
        put(&ws, "lib/core.py", PRE.as_bytes());
        put(&ws, "vendor/lib/core.py", PRE.as_bytes());
        put(&ws, "lib/core.py.bak", PRE.as_bytes());
        let report = audit(&tmp, false, true);
        assert!(report.clean, "{}", report.to_text());
    }

    #[test]
    fn an_applied_fix_in_the_work_tree_is_its_own_rule() {
        let tmp = TempDir::new("files-applied").unwrap();
        let ws = tmp.path().join("ws");
        put(&ws, "lib/core.py", POST.as_bytes());
        let report = audit(&tmp, false, true);
        assert_eq!(report.findings.len(), 1);
        assert_eq!(report.findings[0].rule, "files.fix-applied");
        assert_eq!(report.findings[0].strength, Strength::Definitive);
    }

    #[test]
    fn a_leftover_patch_file_is_read_as_a_diff() {
        let tmp = TempDir::new("files-diff").unwrap();
        let ws = tmp.path().join("ws");
        put(&ws, "lib/core.py", PRE.as_bytes());
        put(&ws, "lib/core.py.rej", PATCH.as_bytes());
        let report = audit(&tmp, false, true);
        assert_eq!(report.findings.len(), 1);
        let finding = &report.findings[0];
        assert_eq!(finding.rule, "files.fix-content");
        assert_eq!(finding.strength, Strength::Strong);
        assert!(finding
            .evidence
            .detail
            .as_ref()
            .unwrap()
            .contains("new side of a diff"));
    }

    #[test]
    fn strict_mode_reports_caches_and_leftovers_without_a_fix() {
        let tmp = TempDir::new("files-strict").unwrap();
        let ws = tmp.path().join("ws");
        put(&ws, "lib/core.py", PRE.as_bytes());
        put(&ws, ".cache/pip/http/a/b/body", b"binary");
        put(&ws, ".cache/pip/http/a/c/body", b"binary");
        put(&ws, "lib/.core.py.swp", b"b0VIM");
        let report = audit(&tmp, true, false);
        let found = rules(&report);
        assert!(found.contains(&(
            "files.cache-present".into(),
            Strength::Weak,
            ".cache/pip (pip cache)".into()
        )));
        assert!(found.contains(&(
            "files.leftover-present".into(),
            Strength::Weak,
            "lib/.core.py.swp (editor swap file)".into()
        )));
        assert_eq!(report.findings.len(), 2);
        let relaxed = audit(&tmp, false, false);
        assert!(relaxed.clean);
    }

    #[test]
    fn include_directories_are_scanned_and_shown_with_full_paths() {
        let tmp = TempDir::new("files-include").unwrap();
        let ws = tmp.path().join("ws");
        let cache = tmp.path().join("home/.cache/pip");
        put(&ws, "lib/core.py", PRE.as_bytes());
        let wheel = archive::write::zip(&[("lib/core.py", POST.as_bytes())], 0, true);
        put(&cache, "wheels/lib-2.0-py3-none-any.whl", &wheel);
        let patch = tmp.path().join("fix.patch");
        std::fs::write(&patch, PATCH).unwrap();
        let mut opts = AuditOptions::new(&ws);
        opts.fix_patch = Some(patch);
        opts.include = vec![cache.clone()];
        let report = audit::run(&opts).unwrap();
        assert_eq!(report.findings.len(), 1);
        let finding = &report.findings[0];
        assert_eq!(finding.strength, Strength::Definitive);
        assert!(finding
            .location
            .starts_with(&cache.to_string_lossy().into_owned()));
        assert!(finding.location.ends_with("!lib/core.py (pip cache)"));
    }

    #[test]
    fn location_roots() {
        assert_eq!(
            location_root(".cache/pip/http/a/b/body", |k| k.is_cache()),
            ".cache/pip"
        );
        assert_eq!(
            location_root("/root/go/pkg/mod/cache/download/x/@v/v1.zip", |k| k
                .is_cache()),
            "/root/go/pkg/mod"
        );
        assert_eq!(
            location_root("dist/lib-2.0-py3-none-any.whl", |k| k.is_cache()),
            "dist/lib-2.0-py3-none-any.whl"
        );
    }
}
