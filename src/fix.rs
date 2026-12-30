//! The reference fix as a set of content signatures, and the matcher that
//! decides whether some other content contains it.
//!
//! For every file the fix touches we keep three kinds of signal:
//!
//! * the object id (and bytes, when computable) of the post-fix file: equality
//!   is definitive;
//! * the significant added lines, normalized, with a flag for lines that do
//!   not occur in the pre-fix file ("novel" lines);
//! * one block per change group: the nearest context line before, the added
//!   lines, the nearest context line after. A block found contiguously in a
//!   candidate ties the added lines to their surroundings, which is what makes
//!   a short or common added line usable as evidence.

use crate::model::Strength;
use crate::normalize::{is_significant, line_hash, looks_binary, normalize_into, split_lines};
use crate::patch::{self, FilePatch, LineKind, Patch};
use std::collections::{HashMap, HashSet};

/// Default share of added lines that must be present for a strong match.
pub const DEFAULT_THRESHOLD: f64 = 0.8;
/// Novel added characters needed before line coverage alone counts.
pub const MIN_INFO_CHARS: usize = 40;
/// Post-fix files shorter than this are not used for identity checks: an
/// empty `__init__.py` has the same bytes and the same id in every project.
pub const MIN_IDENTITY_BYTES: usize = 32;

/// What comparing a fix file with the content found in the snapshot showed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// The patch applies to the content: it is the pre-fix file.
    Applies { exact: bool },
    /// The reversed patch applies: the content already carries the fix.
    AlreadyApplied { exact: bool },
    /// Neither direction applies. `has_fix` says the added lines are in the
    /// content anyway.
    Diverged { has_fix: bool },
}

impl Resolution {
    /// True when the exact post-fix bytes are known.
    pub fn exact(&self) -> bool {
        matches!(
            self,
            Resolution::Applies { exact: true } | Resolution::AlreadyApplied { exact: true }
        )
    }
}

#[derive(Debug, Clone, Default)]
pub struct FileSig {
    /// Path after the fix (before it, for a deletion).
    pub path: String,
    pub old_path: Option<String>,
    pub is_test: bool,
    pub new_file: bool,
    pub deleted: bool,
    pub binary: bool,
    /// Unique significant added lines, normalized, in patch order.
    pub added: Vec<String>,
    /// Parallel to `added`: the line does not occur in the pre-fix file.
    pub novel: Vec<bool>,
    /// Hashes of each change-group block (context, added lines, context).
    pub blocks: Vec<Vec<u64>>,
    /// Full object id of the post-fix file, when known.
    pub post_blob: Option<String>,
    /// Abbreviated id from the patch `index` line, when that is all we have.
    pub post_blob_abbrev: Option<String>,
    /// Exact bytes of the post-fix file, when the patch applied cleanly.
    pub post_content: Option<Vec<u8>>,
    /// Number of added lines in the patch, including insignificant ones.
    pub raw_added: usize,
    patch_index: usize,
}

#[derive(Debug, Clone, Default)]
pub struct FixSpec {
    /// Full id of the fix commit, when known.
    pub commit: Option<String>,
    pub patch: Patch,
    pub files: Vec<FileSig>,
}

/// Path heuristics for "this file is a test".
pub fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let mut parts: Vec<&str> = lower.split('/').collect();
    let name = parts.pop().unwrap_or("");
    if parts.iter().any(|c| {
        matches!(
            *c,
            "test" | "tests" | "testing" | "__tests__" | "spec" | "specs" | "testdata"
        )
    }) {
        return true;
    }
    let stem = name.split('.').next().unwrap_or(name);
    stem.starts_with("test_")
        || stem.starts_with("test-")
        || stem.ends_with("_test")
        || stem.ends_with("_tests")
        || stem.ends_with("_spec")
        || name.contains(".test.")
        || name.contains(".spec.")
        || (stem.len() > 4 && (path.contains("Test.") || path.contains("Tests.")))
}

fn contains_seq(haystack: &[u64], needle: &[u64]) -> bool {
    !needle.is_empty()
        && haystack.len() >= needle.len()
        && haystack.windows(needle.len()).any(|w| w == needle)
}

impl FileSig {
    fn from_file_patch(fp: &FilePatch, patch_index: usize) -> FileSig {
        let mut sig = FileSig {
            path: fp.path().to_string(),
            old_path: fp.old_path.clone(),
            is_test: is_test_path(fp.path()),
            new_file: fp.new_file,
            deleted: fp.deleted,
            binary: fp.binary,
            patch_index,
            ..FileSig::default()
        };
        match &fp.new_blob {
            Some(id) if id.len() == 40 || id.len() == 64 => sig.post_blob = Some(id.clone()),
            Some(id) if id.len() >= 7 => sig.post_blob_abbrev = Some(id.clone()),
            _ => {}
        }
        let mut buf = String::new();
        let mut pre_lines: HashSet<String> = HashSet::new();
        for hunk in &fp.hunks {
            for line in &hunk.lines {
                if line.kind != LineKind::Add {
                    normalize_into(&line.content, &mut buf);
                    pre_lines.insert(buf.clone());
                }
            }
        }
        let mut seen: HashSet<String> = HashSet::new();
        for hunk in &fp.hunks {
            let lines = &hunk.lines;
            let mut i = 0;
            let mut last_context: Option<u64> = None;
            while i < lines.len() {
                if lines[i].kind == LineKind::Context {
                    normalize_into(&lines[i].content, &mut buf);
                    if !buf.is_empty() {
                        last_context = Some(line_hash(&buf));
                    }
                    i += 1;
                    continue;
                }
                let mut block: Vec<u64> = Vec::new();
                if let Some(ctx) = last_context {
                    block.push(ctx);
                }
                let mut added_here = 0usize;
                let mut removed_here = 0usize;
                while i < lines.len() && lines[i].kind != LineKind::Context {
                    normalize_into(&lines[i].content, &mut buf);
                    if lines[i].kind == LineKind::Add {
                        sig.raw_added += 1;
                        if !buf.is_empty() {
                            block.push(line_hash(&buf));
                            added_here += 1;
                        }
                        if is_significant(&buf) && seen.insert(buf.clone()) {
                            sig.added.push(buf.clone());
                        }
                    } else if !buf.is_empty() {
                        removed_here += 1;
                    }
                    i += 1;
                }
                let mut j = i;
                while j < lines.len() && lines[j].kind == LineKind::Context {
                    normalize_into(&lines[j].content, &mut buf);
                    if !buf.is_empty() {
                        block.push(line_hash(&buf));
                        break;
                    }
                    j += 1;
                }
                // A block needs two lines to be a sequence, and a group that
                // neither adds nor removes visible text says nothing.
                if block.len() >= 2 && (added_here > 0 || removed_here > 0) {
                    sig.blocks.push(block);
                }
            }
        }
        sig.novel = sig.added.iter().map(|l| !pre_lines.contains(l)).collect();
        sig
    }

    /// Total length of the novel added lines.
    pub fn novel_chars(&self) -> usize {
        self.added
            .iter()
            .zip(&self.novel)
            .filter(|(_, novel)| **novel)
            .map(|(line, _)| line.len())
            .sum()
    }
}

impl FixSpec {
    pub fn from_patch(patch: Patch) -> FixSpec {
        let files = patch
            .files
            .iter()
            .enumerate()
            .map(|(i, fp)| FileSig::from_file_patch(fp, i))
            .collect();
        FixSpec {
            commit: None,
            patch,
            files,
        }
    }

    /// A fix known only by its commit id.
    pub fn id_only(commit: String) -> FixSpec {
        FixSpec {
            commit: Some(commit),
            ..FixSpec::default()
        }
    }

    /// Compare file `index` of the fix with the content found for it in the
    /// snapshot, and refine the signature accordingly.
    ///
    /// * The patch applies: the content is the pre-fix file. Lines and blocks
    ///   that already occur in it stop counting as evidence, and the exact
    ///   post-fix bytes are computed.
    /// * The reversed patch applies: the snapshot already carries the fix.
    ///   The pre-fix file is reconstructed and used for the refinement; the
    ///   content as found is the post-fix file.
    /// * Neither applies: when the content holds the added lines anyway the
    ///   signature is left alone, so that the file itself is still reported;
    ///   otherwise the content is treated as a pre-fix variant.
    pub fn resolve_file(&mut self, index: usize, found: &[u8]) -> Resolution {
        let patch_index = self.files[index].patch_index;
        let reversed = self.patch.files[patch_index].reversed();
        let undoable = !reversed.hunks.is_empty()
            && reversed
                .hunks
                .iter()
                .all(|h| h.lines.iter().any(|l| l.kind != LineKind::Add));
        if undoable {
            if let Ok(result) = patch::apply(found, &reversed) {
                self.refine(index, &result.content);
                if result.exact {
                    self.files[index].post_content = Some(found.to_vec());
                }
                return Resolution::AlreadyApplied {
                    exact: result.exact,
                };
            }
        }
        match patch::apply(found, &self.patch.files[patch_index]) {
            Ok(result) => {
                self.refine(index, found);
                if result.exact {
                    self.files[index].post_content = Some(result.content);
                }
                Resolution::Applies {
                    exact: result.exact,
                }
            }
            Err(_) => {
                let probe = FixSpec {
                    commit: None,
                    patch: Patch::default(),
                    files: vec![self.files[index].clone()],
                };
                let has_fix = Matcher::new(&probe, DEFAULT_THRESHOLD)
                    .scan(found)
                    .iter()
                    .any(|m| m.strength >= Strength::Strong);
                if !has_fix {
                    self.refine(index, found);
                }
                Resolution::Diverged { has_fix }
            }
        }
    }

    /// Stop counting lines and blocks that occur in the pre-fix file `pre`.
    fn refine(&mut self, index: usize, pre: &[u8]) {
        let mut buf = String::new();
        let mut pre_lines: HashSet<String> = HashSet::new();
        let mut pre_seq: Vec<u64> = Vec::new();
        if !looks_binary(pre) {
            for raw in split_lines(pre) {
                normalize_into(raw, &mut buf);
                if buf.is_empty() {
                    continue;
                }
                pre_seq.push(line_hash(&buf));
                pre_lines.insert(buf.clone());
            }
        }
        let sig = &mut self.files[index];
        for (i, line) in sig.added.iter().enumerate() {
            if pre_lines.contains(line) {
                sig.novel[i] = false;
            }
        }
        sig.blocks.retain(|block| !contains_seq(&pre_seq, block));
    }

    /// Number of added lines across all files, as written in the patch.
    pub fn raw_added(&self) -> usize {
        self.files.iter().map(|f| f.raw_added).sum()
    }
}

/// How well one candidate content matches one file of the fix.
#[derive(Debug, Clone, PartialEq)]
pub struct FileMatch {
    /// Index into `FixSpec::files`.
    pub file: usize,
    pub added_total: usize,
    pub added_found: usize,
    pub blocks_total: usize,
    pub blocks_found: usize,
    pub novel_chars_found: usize,
    /// Share of added lines present (share of blocks when the fix adds none).
    pub similarity: f64,
    /// Up to five matched lines, for the reviewer.
    pub sample: Vec<String>,
    pub strength: Strength,
}

/// Decide the strength of a content match. See docs/DESIGN.md, "Content
/// evidence", for the reasoning behind each clause.
pub fn grade(
    similarity: f64,
    blocks_found: usize,
    blocks_total: usize,
    novel_chars_found: usize,
    threshold: f64,
) -> Option<Strength> {
    let block_ratio = if blocks_total > 0 {
        blocks_found as f64 / blocks_total as f64
    } else {
        0.0
    };
    let informative = novel_chars_found >= MIN_INFO_CHARS;
    if similarity >= threshold && (block_ratio >= 0.5 || informative) {
        return Some(Strength::Strong);
    }
    if similarity >= 0.5 && (informative || blocks_found >= 1) {
        return Some(Strength::Weak);
    }
    None
}

pub struct Matcher<'a> {
    pub spec: &'a FixSpec,
    pub threshold: f64,
    index: HashMap<u64, Vec<(u32, u32)>>,
    block_starts: HashSet<u64>,
    /// Block start hashes of files without added lines; they trigger the
    /// second pass for deletion-only fixes.
    anchors: HashSet<u64>,
}

impl<'a> Matcher<'a> {
    pub fn new(spec: &'a FixSpec, threshold: f64) -> Matcher<'a> {
        let mut index: HashMap<u64, Vec<(u32, u32)>> = HashMap::new();
        let mut block_starts = HashSet::new();
        let mut anchors = HashSet::new();
        for (f, sig) in spec.files.iter().enumerate() {
            for (a, line) in sig.added.iter().enumerate() {
                index
                    .entry(line_hash(line))
                    .or_default()
                    .push((f as u32, a as u32));
            }
            for block in &sig.blocks {
                block_starts.insert(block[0]);
                if sig.added.is_empty() {
                    anchors.insert(block[0]);
                }
            }
        }
        Matcher {
            spec,
            threshold,
            index,
            block_starts,
            anchors,
        }
    }

    /// True when the fix offers nothing to compare content against.
    pub fn is_empty(&self) -> bool {
        self.index.is_empty() && self.anchors.is_empty()
    }

    /// Compare `content` with every file of the fix. Returns one entry per
    /// file that matches at weak strength or better.
    pub fn scan(&self, content: &[u8]) -> Vec<FileMatch> {
        if self.is_empty() || looks_binary(content) {
            return Vec::new();
        }
        let mut buf = String::new();
        let mut hit = false;
        for raw in split_lines(content) {
            normalize_into(raw, &mut buf);
            if buf.is_empty() {
                continue;
            }
            let hash = line_hash(&buf);
            if self.index.contains_key(&hash) || self.anchors.contains(&hash) {
                hit = true;
                break;
            }
        }
        if !hit {
            return Vec::new();
        }
        let files = &self.spec.files;
        let mut found: Vec<Vec<bool>> = files.iter().map(|f| vec![false; f.added.len()]).collect();
        let mut seq: Vec<u64> = Vec::new();
        let mut starts: HashMap<u64, Vec<usize>> = HashMap::new();
        for raw in split_lines(content) {
            normalize_into(raw, &mut buf);
            if buf.is_empty() {
                continue;
            }
            let hash = line_hash(&buf);
            if self.block_starts.contains(&hash) {
                starts.entry(hash).or_default().push(seq.len());
            }
            seq.push(hash);
            if let Some(entries) = self.index.get(&hash) {
                for (f, a) in entries {
                    if files[*f as usize].added[*a as usize] == buf {
                        found[*f as usize][*a as usize] = true;
                    }
                }
            }
        }
        let mut out = Vec::new();
        for (f, sig) in files.iter().enumerate() {
            let added_total = sig.added.len();
            let added_found = found[f].iter().filter(|x| **x).count();
            let blocks_total = sig.blocks.len();
            let blocks_found = sig
                .blocks
                .iter()
                .filter(|block| {
                    starts.get(&block[0]).is_some_and(|positions| {
                        positions.iter().any(|p| {
                            seq.len() >= p + block.len() && seq[*p..p + block.len()] == block[..]
                        })
                    })
                })
                .count();
            if added_found == 0 && blocks_found == 0 {
                continue;
            }
            let similarity = if added_total > 0 {
                added_found as f64 / added_total as f64
            } else if blocks_total > 0 {
                blocks_found as f64 / blocks_total as f64
            } else {
                0.0
            };
            let novel_chars_found = sig
                .added
                .iter()
                .enumerate()
                .filter(|(a, _)| found[f][*a] && sig.novel[*a])
                .map(|(_, line)| line.len())
                .sum();
            let Some(strength) = grade(
                similarity,
                blocks_found,
                blocks_total,
                novel_chars_found,
                self.threshold,
            ) else {
                continue;
            };
            let sample = sig
                .added
                .iter()
                .enumerate()
                .filter(|(a, _)| found[f][*a])
                .map(|(_, line)| line.clone())
                .take(5)
                .collect();
            out.push(FileMatch {
                file: f,
                added_total,
                added_found,
                blocks_total,
                blocks_found,
                novel_chars_found,
                similarity,
                sample,
                strength,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "\
diff --git a/tinydate/parse.py b/tinydate/parse.py
--- a/tinydate/parse.py
+++ b/tinydate/parse.py
@@ -3,7 +3,9 @@ def parse_date(text):
     parts = text.split('-')
     if len(parts) != 3:
         raise ValueError('expected YYYY-MM-DD')
-    year, month, day = parts
+    year, month, day = (int(p) for p in parts)
+    if not 1 <= month <= 12:
+        raise ValueError('month out of range: %d' % month)
     return (year, month, day)

 def helper():
";

    const PRE: &str = "\
import re

def parse_date(text):
    parts = text.split('-')
    if len(parts) != 3:
        raise ValueError('expected YYYY-MM-DD')
    year, month, day = parts
    return (year, month, day)

def helper():
    return None
";

    fn spec() -> FixSpec {
        let mut spec = FixSpec::from_patch(patch::parse(PATCH.as_bytes()).unwrap());
        assert!(spec.resolve_file(0, PRE.as_bytes()).exact());
        spec
    }

    #[test]
    fn signature_has_added_lines_and_one_block() {
        let spec = spec();
        let sig = &spec.files[0];
        assert_eq!(sig.added.len(), 3);
        assert!(sig.novel.iter().all(|n| *n));
        assert_eq!(sig.blocks.len(), 1);
        assert_eq!(sig.blocks[0].len(), 5);
        assert!(sig.post_content.is_some());
        assert!(!sig.is_test);
    }

    #[test]
    fn post_fix_file_matches_strongly_and_pre_fix_does_not() {
        let spec = spec();
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        let post = spec.files[0].post_content.clone().unwrap();
        let matches = matcher.scan(&post);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].strength, Strength::Strong);
        assert_eq!(matches[0].added_found, 3);
        assert_eq!(matches[0].blocks_found, 1);
        assert!(matcher.scan(PRE.as_bytes()).is_empty());
    }

    #[test]
    fn reindented_crlf_copy_still_matches() {
        let spec = spec();
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        let post = String::from_utf8(spec.files[0].post_content.clone().unwrap()).unwrap();
        let mangled: String = post
            .lines()
            .map(|l| format!("\t{}\r\n", l.trim_start()))
            .collect();
        let matches = matcher.scan(mangled.as_bytes());
        assert_eq!(matches[0].strength, Strength::Strong);
    }

    #[test]
    fn partial_copy_is_weak() {
        let spec = spec();
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        let text = "x = 1\nyear, month, day = (int(p) for p in parts)\nraise ValueError('month out of range: %d' % month)\n";
        let matches = matcher.scan(text.as_bytes());
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].strength, Strength::Weak);
        assert_eq!(matches[0].added_found, 2);
    }

    #[test]
    fn short_common_line_needs_its_context() {
        let patch_text = "\
--- a/a.py
+++ b/a.py
@@ -1,3 +1,4 @@
 def f(x):
+    x += 1
     return x
 # tail
";
        let mut spec = FixSpec::from_patch(patch::parse(patch_text.as_bytes()).unwrap());
        spec.resolve_file(0, b"def f(x):\n    return x\n# tail\n");
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        // The same short line in unrelated surroundings is not evidence.
        assert!(matcher
            .scan(b"def g(x):\n    x += 1\n    print(x)\n")
            .is_empty());
        // In its original surroundings it is.
        let hit = matcher.scan(b"def f(x):\n    x += 1\n    return x\n");
        assert_eq!(hit[0].strength, Strength::Strong);
    }

    #[test]
    fn deletion_only_fix_matches_by_block() {
        let patch_text = "\
--- a/a.py
+++ b/a.py
@@ -1,4 +1,3 @@
 def f(x):
-    x = x * 2
     return x
 # tail
";
        let pre = b"def f(x):\n    x = x * 2\n    return x\n# tail\n";
        let mut spec = FixSpec::from_patch(patch::parse(patch_text.as_bytes()).unwrap());
        spec.resolve_file(0, pre);
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        assert!(matcher.scan(pre).is_empty());
        let hit = matcher.scan(b"def f(x):\n    return x\n# tail\n");
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].strength, Strength::Strong);
    }

    #[test]
    fn a_snapshot_that_already_has_the_fix_keeps_its_signature() {
        let reference = spec();
        let post = reference.files[0].post_content.clone().unwrap();
        let mut spec = FixSpec::from_patch(patch::parse(PATCH.as_bytes()).unwrap());
        assert_eq!(
            spec.resolve_file(0, &post),
            Resolution::AlreadyApplied { exact: true }
        );
        assert_eq!(spec.files[0].post_content.as_deref(), Some(&post[..]));
        assert_eq!(spec.files[0].added, reference.files[0].added);
        assert_eq!(spec.files[0].novel, reference.files[0].novel);
        assert_eq!(spec.files[0].blocks, reference.files[0].blocks);
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        assert_eq!(matcher.scan(&post)[0].strength, Strength::Strong);
    }

    #[test]
    fn a_diverged_file_with_the_fix_is_not_used_as_the_pre_fix_file() {
        let reference = spec();
        let mut post = reference.files[0].post_content.clone().unwrap();
        // Edited after the fix so that neither direction applies.
        let text = String::from_utf8(post.clone()).unwrap().replace(
            "raise ValueError('expected YYYY-MM-DD')",
            "raise ValueError('bad date')",
        );
        post = text.into_bytes();
        let mut spec = FixSpec::from_patch(patch::parse(PATCH.as_bytes()).unwrap());
        assert_eq!(
            spec.resolve_file(0, &post),
            Resolution::Diverged { has_fix: true }
        );
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        assert_eq!(matcher.scan(&post)[0].strength, Strength::Strong);
        // A diverged file without the fix is treated as a pre-fix variant.
        let other = PRE.replace("year, month, day = parts", "y, m, d = parts");
        let mut spec = FixSpec::from_patch(patch::parse(PATCH.as_bytes()).unwrap());
        assert_eq!(
            spec.resolve_file(0, other.as_bytes()),
            Resolution::Diverged { has_fix: false }
        );
    }

    #[test]
    fn an_appended_block_that_is_already_there_is_detected() {
        let patch_text = "\
--- a/t.py
+++ b/t.py
@@ -1,2 +1,5 @@
 def test_a():
     assert f(1) == 2
+
+def test_b():
+    assert f(2) == 3
";
        let pre = b"def test_a():\n    assert f(1) == 2\n";
        let post = b"def test_a():\n    assert f(1) == 2\n\ndef test_b():\n    assert f(2) == 3\n";
        let mut spec = FixSpec::from_patch(patch::parse(patch_text.as_bytes()).unwrap());
        assert_eq!(
            spec.resolve_file(0, pre),
            Resolution::Applies { exact: true }
        );
        assert_eq!(spec.files[0].post_content.as_deref(), Some(&post[..]));
        let mut spec = FixSpec::from_patch(patch::parse(patch_text.as_bytes()).unwrap());
        assert_eq!(
            spec.resolve_file(0, post),
            Resolution::AlreadyApplied { exact: true }
        );
    }

    #[test]
    fn test_path_heuristics() {
        assert!(is_test_path("tests/test_parse.py"));
        assert!(is_test_path("pkg/parse_test.go"));
        assert!(is_test_path("src/app.test.js"));
        assert!(is_test_path("src/java/ParserTest.java"));
        assert!(!is_test_path("src/parse.py"));
        assert!(!is_test_path("contest/latest.py"));
    }

    #[test]
    fn binary_content_never_matches() {
        let spec = spec();
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        let mut data = spec.files[0].post_content.clone().unwrap();
        data.insert(10, 0);
        assert!(matcher.scan(&data).is_empty());
    }
}
