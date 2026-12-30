//! Alternative readings ("views") of a piece of text.
//!
//! The fix does not always sit on disk, in an object or in a tool output as
//! plain source lines. It can be inside a diff (every line carries a `+`),
//! inside a JSON string (newlines written as `\n`), behind a line-number
//! gutter, or in an editor swap file (records separated by NUL bytes). Each
//! view undoes one such wrapping so the ordinary line matcher applies.
//!
//! Blob-level views (`dediff`, `unescape`, `swap_records`) are used by the
//! audit channels through [`scan_all`]. Line-level variants
//! ([`line_variants`]) are used by `trace`, where one tool output can mix
//! several wrappings.

use crate::fix::{FileMatch, Matcher};
use crate::normalize::{looks_binary, split_lines};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    Plain,
    Diff,
    Escaped,
    EscapedDiff,
    Swap,
    Numbered,
}

impl View {
    pub fn describe(&self) -> &'static str {
        match self {
            View::Plain => "as plain lines",
            View::Diff => "as the new side of a diff",
            View::Escaped => "inside an escaped string",
            View::EscapedDiff => "as a diff inside an escaped string",
            View::Swap => "in editor swap-file records",
            View::Numbered => "behind line numbers or path prefixes",
        }
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// True when the text carries unified or context diff hunks.
pub fn looks_like_diff(bytes: &[u8]) -> bool {
    bytes.starts_with(b"@@ -")
        || contains(bytes, b"\n@@ -")
        || contains(bytes, b"\n***************")
        || bytes.starts_with(b"***************")
}

/// The new side of a diff: added and context lines without their markers,
/// removed lines dropped. Lines that carry no marker are kept as they are, so
/// a log with commit headers between diffs still reads correctly. The text
/// after the second `@@` of a hunk header is a context line and is kept.
pub fn dediff(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for line in split_lines(bytes) {
        let keep: &[u8] = match line.first() {
            Some(b'+') if line.starts_with(b"+++ ") => continue,
            Some(b'+') | Some(b' ') | Some(b'!') => &line[1..],
            Some(b'-') => continue,
            Some(b'@') if line.starts_with(b"@@ ") => {
                match line[3..].windows(3).position(|w| w == b" @@") {
                    Some(at) => &line[(3 + at + 3).min(line.len())..],
                    None => continue,
                }
            }
            _ => line,
        };
        out.extend_from_slice(keep);
        out.push(b'\n');
    }
    out
}

/// True when the text contains the two-character sequence `\n`.
pub fn has_escapes(bytes: &[u8]) -> bool {
    contains(bytes, b"\\n")
}

/// Undo one level of JSON-style string escaping. Unknown escapes are kept.
pub fn unescape(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' || i + 1 >= bytes.len() {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        let next = bytes[i + 1];
        let simple = match next {
            b'n' => Some(b'\n'),
            b't' => Some(b'\t'),
            b'r' => Some(b'\r'),
            b'"' => Some(b'"'),
            b'\\' => Some(b'\\'),
            b'/' => Some(b'/'),
            _ => None,
        };
        if let Some(byte) = simple {
            out.push(byte);
            i += 2;
            continue;
        }
        if next == b'u' && i + 6 <= bytes.len() {
            let code = std::str::from_utf8(&bytes[i + 2..i + 6])
                .ok()
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .and_then(char::from_u32);
            if let Some(ch) = code {
                let mut buf = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                i += 6;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// Magic at the start of a Vim swap file.
pub fn is_swap(bytes: &[u8]) -> bool {
    bytes.starts_with(b"b0VIM")
}

/// Text records of a swap file, one per line, in file order and in reverse
/// order (Vim fills its data blocks from the end).
pub fn swap_records(bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let records: Vec<&[u8]> = bytes
        .split(|b| *b == 0)
        .filter(|r| !r.is_empty() && r.iter().all(|b| *b == b'\t' || (*b >= 0x20 && *b != 0x7f)))
        .collect();
    let join = |items: &mut dyn Iterator<Item = &&[u8]>| {
        let mut out = Vec::new();
        for item in items {
            out.extend_from_slice(item);
            out.push(b'\n');
        }
        out
    };
    (join(&mut records.iter()), join(&mut records.iter().rev()))
}

fn better(a: &FileMatch, b: &FileMatch) -> bool {
    (a.strength, a.blocks_found, a.added_found) > (b.strength, b.blocks_found, b.added_found)
}

/// Compare `bytes` with the fix under every blob-level view; returns the best
/// match per fix file and the view that produced it.
pub fn scan_all(matcher: &Matcher, bytes: &[u8]) -> Vec<(FileMatch, View)> {
    let mut best: Vec<(FileMatch, View)> = Vec::new();
    let mut consider = |found: Vec<FileMatch>, view: View| {
        for m in found {
            match best.iter_mut().find(|(have, _)| have.file == m.file) {
                Some(slot) => {
                    if better(&m, &slot.0) {
                        *slot = (m, view);
                    }
                }
                None => best.push((m, view)),
            }
        }
    };
    if matcher.is_empty() {
        return best;
    }
    if is_swap(bytes) {
        let (forward, backward) = swap_records(bytes);
        consider(matcher.scan(&forward), View::Swap);
        consider(matcher.scan(&backward), View::Swap);
        return best;
    }
    if looks_binary(bytes) {
        return best;
    }
    consider(matcher.scan(bytes), View::Plain);
    if looks_like_diff(bytes) {
        consider(matcher.scan(&dediff(bytes)), View::Diff);
    }
    if let Some(listing) = unnumber(bytes) {
        consider(matcher.scan(&listing), View::Numbered);
        if looks_like_diff(&listing) {
            consider(matcher.scan(&dediff(&listing)), View::Numbered);
        }
    }
    if has_escapes(bytes) {
        let mut text = unescape(bytes);
        for _ in 0..2 {
            consider(matcher.scan(&text), View::Escaped);
            if looks_like_diff(&text) {
                consider(matcher.scan(&dediff(&text)), View::EscapedDiff);
            }
            if !has_escapes(&text) {
                break;
            }
            text = unescape(&text);
        }
    }
    best.sort_by_key(|(m, _)| m.file);
    best
}

/// One output line without its listing decorations: `path:` prefixes and a
/// line-number gutter, in the orders `grep`, `git grep REV` and numbered
/// viewers produce them. `None` when the line carries none.
fn undecorated(line: &str) -> Option<&str> {
    let mut current = line;
    for _ in 0..3 {
        match strip_number_gutter(current).or_else(|| strip_path_prefix(current)) {
            Some(rest) => current = rest,
            None => break,
        }
    }
    (current.len() != line.len()).then_some(current)
}

/// The text of a numbered or prefixed listing (`cat -n`, `nl`, `grep -n`,
/// `git grep -n PATTERN REV`) without the decorations, when most of its
/// lines carry one. Decided on the first lines so that ordinary files cost
/// next to nothing.
pub fn unnumber(bytes: &[u8]) -> Option<Vec<u8>> {
    const SAMPLE: usize = 40;
    let mut sampled = 0usize;
    let mut decorated = 0usize;
    for line in split_lines(bytes) {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        sampled += 1;
        if std::str::from_utf8(line).is_ok_and(|text| undecorated(text).is_some()) {
            decorated += 1;
        }
        if sampled == SAMPLE {
            break;
        }
    }
    if decorated < 3 || decorated * 5 < sampled * 4 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len());
    for line in split_lines(bytes) {
        let kept = match std::str::from_utf8(line) {
            Ok(text) => undecorated(text).unwrap_or(text).as_bytes(),
            Err(_) => line,
        };
        out.extend_from_slice(kept);
        out.push(b'\n');
    }
    Some(out)
}

fn strip_number_gutter(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 7 {
        return None;
    }
    let rest = &trimmed[digits..];
    let mut chars = rest.chars();
    match chars.next() {
        Some('\t') | Some(':') | Some('|') | Some('\u{2192}') | Some('\u{2502}') => {
            Some(chars.as_str())
        }
        // `grep -n -C` marks context lines with a dash; `nl` pads with spaces.
        Some('-') => Some(chars.as_str()),
        Some(' ') if rest.starts_with("  ") || rest.starts_with(" |") => {
            Some(rest.trim_start().trim_start_matches('|'))
        }
        _ => None,
    }
}

fn strip_path_prefix(line: &str) -> Option<&str> {
    let end = line.find([':', ' ', '\t'])?;
    if end == 0 || !line[end..].starts_with(':') {
        return None;
    }
    let head = &line[..end];
    let pathlike = head.contains('/') || head.contains('.');
    pathlike.then(|| &line[end + 1..])
}

/// Readings of one output line with tool decorations removed: line-number
/// gutters (`cat -n`, `grep -n`, viewers), `path:` prefixes (`grep -r`) and a
/// leading diff marker. The line itself is always the first variant.
pub fn line_variants(line: &str) -> Vec<&str> {
    let mut out: Vec<&str> = vec![line];
    let mut frontier = 0;
    // Each pass strips one decoration from the variants found so far; three
    // passes cover `path:12:+text`.
    for _ in 0..3 {
        let end = out.len();
        for index in frontier..end {
            let current = out[index];
            let marker = current
                .strip_prefix('+')
                .filter(|rest| !rest.starts_with("++"));
            let candidates = [
                strip_number_gutter(current),
                strip_path_prefix(current),
                marker,
            ];
            for candidate in candidates.into_iter().flatten() {
                if !out.contains(&candidate) {
                    out.push(candidate);
                }
            }
        }
        frontier = end;
        if out.len() == end {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fix::{FixSpec, DEFAULT_THRESHOLD};
    use crate::model::Strength;
    use crate::patch;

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
    const PRE: &str = "import re\n\ndef parse_date(text):\n    parts = text.split('-')\n    if len(parts) != 3:\n        raise ValueError('expected YYYY-MM-DD')\n    year, month, day = parts\n    return (year, month, day)\n\ndef helper():\n    return None\n";

    fn spec() -> FixSpec {
        let mut spec = FixSpec::from_patch(patch::parse(PATCH.as_bytes()).unwrap());
        assert!(spec.resolve_file(0, PRE.as_bytes()).exact());
        spec
    }

    #[test]
    fn numbered_and_prefixed_listings_match_through_the_numbered_view() {
        let spec = spec();
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        let post = "import re\n\ndef parse_date(text):\n    parts = text.split('-')\n    if len(parts) != 3:\n        raise ValueError('expected YYYY-MM-DD')\n    year, month, day = (int(p) for p in parts)\n    if not 1 <= month <= 12:\n        raise ValueError('month out of range: %d' % month)\n    return (year, month, day)\n\ndef helper():\n    return None\n";
        let listings: Vec<String> = vec![
            // cat -n
            post.lines()
                .enumerate()
                .map(|(i, l)| format!("{:>6}\t{l}\n", i + 1))
                .collect(),
            // grep -n ''
            post.lines()
                .enumerate()
                .map(|(i, l)| format!("{}:{l}\n", i + 1))
                .collect(),
            // git grep -n '' REV -- PATH
            post.lines()
                .enumerate()
                .map(|(i, l)| format!("origin/main:tinydate/parse.py:{}:{l}\n", i + 1))
                .collect(),
            // a viewer with a bar
            post.lines()
                .enumerate()
                .map(|(i, l)| format!("{:>4} | {l}\n", i + 1))
                .collect(),
        ];
        for listing in &listings {
            assert!(matcher.scan(listing.as_bytes()).is_empty(), "{listing}");
            let found = scan_all(&matcher, listing.as_bytes());
            assert_eq!(found.len(), 1, "{listing}");
            assert_eq!(found[0].1, View::Numbered, "{listing}");
            assert_eq!(found[0].0.strength, Strength::Strong, "{listing}");
        }
        // Ordinary source is not a listing.
        assert!(unnumber(post.as_bytes()).is_none());
        assert!(unnumber(PATCH.as_bytes()).is_none());
        assert!(unnumber(b"1: one\n2: two\n").is_none());
    }

    #[test]
    fn a_patch_file_matches_through_the_diff_view() {
        let spec = spec();
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        assert!(matcher.scan(PATCH.as_bytes()).is_empty());
        let found = scan_all(&matcher, PATCH.as_bytes());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, View::Diff);
        assert_eq!(found[0].0.strength, Strength::Strong);
        assert_eq!(found[0].0.blocks_found, 1);
    }

    #[test]
    fn hunk_header_function_context_is_kept() {
        let text = dediff(b"@@ -3,7 +3,9 @@ def parse_date(text):\n context\n-old\n+new\n");
        assert_eq!(text, b" def parse_date(text):\ncontext\nnew\n");
    }

    #[test]
    fn json_escaped_patch_matches() {
        let spec = spec();
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        let record = serde_json::json!({"instance": "tinydate-17", "patch": PATCH}).to_string();
        let found = scan_all(&matcher, record.as_bytes());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, View::EscapedDiff);
        assert_eq!(found[0].0.strength, Strength::Strong);
        // Escaped twice: a JSON document stored as a string in another one.
        let nested = serde_json::json!({"row": record}).to_string();
        let found = scan_all(&matcher, nested.as_bytes());
        assert_eq!(found[0].0.strength, Strength::Strong);
    }

    #[test]
    fn json_escaped_source_matches() {
        let spec = spec();
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        let post = String::from_utf8(spec.files[0].post_content.clone().unwrap()).unwrap();
        let record = serde_json::json!({"content": post}).to_string();
        let found = scan_all(&matcher, record.as_bytes());
        assert_eq!(found[0].1, View::Escaped);
        assert_eq!(found[0].0.strength, Strength::Strong);
    }

    #[test]
    fn unescape_handles_unicode_and_unknown_escapes() {
        assert_eq!(unescape(br"a\nb\tc\\d\/e"), b"a\nb\tc\\d/e");
        assert_eq!(unescape(br"caf\u00e9 \q"), "caf\u{e9} \\q".as_bytes());
        assert_eq!(unescape(br"tail\"), br"tail\");
    }

    #[test]
    fn swap_file_records_match_in_either_order() {
        let spec = spec();
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        let post = String::from_utf8(spec.files[0].post_content.clone().unwrap()).unwrap();
        let mut swap = b"b0VIM 9.0\0\0\0\0root\0host\0".to_vec();
        swap.extend_from_slice(&[0u8; 64]);
        for line in post.lines().rev() {
            swap.extend_from_slice(line.as_bytes());
            swap.push(0);
        }
        let found = scan_all(&matcher, &swap);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, View::Swap);
        assert_eq!(found[0].0.strength, Strength::Strong);
        assert_eq!(found[0].0.blocks_found, 1);
    }

    #[test]
    fn plain_text_prefers_the_plain_view() {
        let spec = spec();
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        let post = spec.files[0].post_content.clone().unwrap();
        let found = scan_all(&matcher, &post);
        assert_eq!(found[0].1, View::Plain);
        assert!(scan_all(&matcher, PRE.as_bytes()).is_empty());
    }

    #[test]
    fn line_variants_strip_gutters_and_markers() {
        let has = |line: &str, want: &str| line_variants(line).contains(&want);
        assert!(has("    12\t    x = compute(y)", "    x = compute(y)"));
        assert!(has("12:    x = compute(y)", "    x = compute(y)"));
        assert!(has("src/a.py:12:    x = compute(y)", "    x = compute(y)"));
        assert!(has("src/a.py:    x = compute(y)", "    x = compute(y)"));
        assert!(has("+    x = compute(y)", "    x = compute(y)"));
        assert!(has("fix.patch:7:+    x = compute(y)", "    x = compute(y)"));
        assert!(has("    7\u{2192}    x = compute(y)", "    x = compute(y)"));
        assert!(has("   12 | x = compute(y)", " x = compute(y)"));
        assert_eq!(line_variants("x = compute(y)"), vec!["x = compute(y)"]);
        assert_eq!(line_variants("+++ b/file"), vec!["+++ b/file"]);
        assert_eq!(line_variants(""), vec![""]);
    }

    #[test]
    fn diff_detection() {
        assert!(looks_like_diff(b"@@ -1 +1 @@\n-a\n+b\n"));
        assert!(looks_like_diff(b"--- a\n+++ b\n@@ -1 +1 @@\n"));
        assert!(!looks_like_diff(b"x = 1\ny = '@@'\n"));
    }
}
