//! The tests channel: the reference's hidden test files present on disk.
//!
//! A test file counts as hidden when it comes from `--tests PATCH`, or when
//! it is part of the fix and its path looks like a test (see
//! `fix::is_test_path`). The channel reports, from the shared scan:
//!
//! * a byte-identical copy of a hidden test file anywhere on disk or inside
//!   an archive (definitive);
//! * the added lines of a hidden test in any file (strong or weak);
//! * a file sitting at the path where the reference creates a new test file,
//!   with other content (weak: the name alone tells what is tested).
//!
//! Hidden tests in the object store are found by the git channel, which
//! compares every object with every file of the fix, tests included.

use super::files::{hit_finding, location_of};
use super::{Ctx, Sink};
use crate::model::{Channel, Evidence, Finding, Strength};
use crate::util::shell_quote;
use std::collections::HashSet;

pub fn run(ctx: &Ctx, sink: &mut Sink) -> Result<(), String> {
    let Some(fix) = ctx.fix else {
        return Ok(());
    };
    let mut reported: HashSet<(usize, usize)> = HashSet::new();
    for hit in &ctx.scan.hits {
        let sig = &fix.files[hit.found.file];
        if !sig.is_test {
            continue;
        }
        if hit.member.is_none() {
            reported.insert((hit.entry, hit.found.file));
        }
        sink.push(hit_finding(
            ctx,
            hit,
            sig,
            Channel::Tests,
            ("tests.hidden-test-present", "tests.hidden-test-content"),
            ("the hidden test file", "the hidden test file"),
        ));
    }
    for (index, sig) in fix.files.iter().enumerate() {
        if !sig.is_test || !sig.new_file || sig.deleted {
            continue;
        }
        let at_path = ctx
            .tree
            .entries
            .iter()
            .enumerate()
            .find(|(_, e)| e.root == 0 && e.rel == sig.path);
        let Some((entry_index, entry)) = at_path else {
            continue;
        };
        if reported.contains(&(entry_index, index)) {
            continue;
        }
        sink.push(Finding {
            rule: "tests.hidden-test-path".into(),
            channel: Channel::Tests,
            strength: Strength::Weak,
            location: location_of(entry, None),
            path: Some(entry.display.clone()),
            message: format!(
                "a file exists at {}, where the reference adds a new test file; its content is different",
                sig.path
            ),
            evidence: Evidence::presence(
                "the name of a hidden test file tells what is tested".to_string(),
            ),
            verify: Some(format!(
                "ls -l {}",
                shell_quote(&entry.path.to_string_lossy())
            )),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::archive;
    use crate::audit::{self, AuditOptions};
    use crate::model::{AuditReport, Channel, Strength};
    use crate::util::TempDir;
    use std::path::Path;

    const FIX: &str = "\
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
    const TESTS: &str = "\
diff --git a/checks/empty_input.py b/checks/empty_input.py
new file mode 100644
--- /dev/null
+++ b/checks/empty_input.py
@@ -0,0 +1,6 @@
+import pytest
+from lib.core import total
+
+def test_total_rejects_empty_input():
+    with pytest.raises(ValueError, match='at least one value'):
+        total([])
";
    const PRE: &str = "def total(values):\n    return sum(values)\n\n# end\n";
    const TEST_BODY: &str = "import pytest\nfrom lib.core import total\n\ndef test_total_rejects_empty_input():\n    with pytest.raises(ValueError, match='at least one value'):\n        total([])\n";

    fn put(root: &Path, rel: &str, content: &[u8]) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn audit(tmp: &TempDir) -> AuditReport {
        let ws = tmp.path().join("ws");
        put(&ws, "lib/core.py", PRE.as_bytes());
        let fix = tmp.path().join("fix.patch");
        let tests = tmp.path().join("tests.patch");
        std::fs::write(&fix, FIX).unwrap();
        std::fs::write(&tests, TESTS).unwrap();
        let mut opts = AuditOptions::new(&ws);
        opts.fix_patch = Some(fix);
        opts.tests_patch = Some(tests);
        audit::run(&opts).unwrap()
    }

    #[test]
    fn a_hidden_test_at_its_own_path_is_definitive() {
        let tmp = TempDir::new("tests-own").unwrap();
        put(
            &tmp.path().join("ws"),
            "checks/empty_input.py",
            TEST_BODY.as_bytes(),
        );
        let report = audit(&tmp);
        assert_eq!(report.findings.len(), 1, "{}", report.to_text());
        let finding = &report.findings[0];
        assert_eq!(finding.rule, "tests.hidden-test-present");
        assert_eq!(finding.channel, Channel::Tests);
        assert_eq!(finding.strength, Strength::Definitive);
        assert_eq!(finding.location, "checks/empty_input.py");
    }

    #[test]
    fn a_renamed_or_packed_copy_is_found_by_content() {
        let tmp = TempDir::new("tests-copy").unwrap();
        let ws = tmp.path().join("ws");
        put(
            &ws,
            "scratch/draft_checks.py",
            format!("# draft\n{TEST_BODY}").as_bytes(),
        );
        let sdist = archive::write::tar_gz(
            &[("lib-2.0/checks/empty_input.py", TEST_BODY.as_bytes())],
            0,
        );
        put(&ws, "downloads/lib-2.0.tar.gz", &sdist);
        let report = audit(&tmp);
        let found: Vec<(&str, Strength, &str)> = report
            .findings
            .iter()
            .map(|f| (f.rule.as_str(), f.strength, f.location.as_str()))
            .collect();
        assert_eq!(
            found,
            vec![
                (
                    "tests.hidden-test-present",
                    Strength::Definitive,
                    "downloads/lib-2.0.tar.gz!lib-2.0/checks/empty_input.py"
                ),
                (
                    "tests.hidden-test-content",
                    Strength::Strong,
                    "scratch/draft_checks.py"
                ),
            ]
        );
    }

    #[test]
    fn a_different_file_at_the_test_path_is_weak() {
        let tmp = TempDir::new("tests-path").unwrap();
        put(
            &tmp.path().join("ws"),
            "checks/empty_input.py",
            b"# placeholder\n",
        );
        let report = audit(&tmp);
        assert_eq!(report.findings.len(), 1, "{}", report.to_text());
        assert_eq!(report.findings[0].rule, "tests.hidden-test-path");
        assert_eq!(report.findings[0].strength, Strength::Weak);
    }

    #[test]
    fn visible_tests_and_the_pre_fix_tree_are_clean() {
        let tmp = TempDir::new("tests-clean").unwrap();
        put(
            &tmp.path().join("ws"),
            "checks/basic.py",
            b"from lib.core import total\n\ndef test_total():\n    assert total([1, 2]) == 3\n",
        );
        let report = audit(&tmp);
        assert!(report.clean, "{}", report.to_text());
    }
}
