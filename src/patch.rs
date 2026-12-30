//! Unified diff parsing and exact application.
//!
//! The parser accepts what `git diff`, `git format-patch`, `git show` and
//! plain `diff -u` produce: optional mail preamble, `diff --git` headers with
//! extended lines (renames, modes, `index`), quoted paths, CRLF content,
//! `\ No newline at end of file` markers and binary stubs. Hunk lines are kept
//! as bytes so that applying a patch reproduces the post-fix file exactly and
//! its git object id can be computed.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Add,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HunkLine {
    pub kind: LineKind,
    /// Line content without the leading marker and without the newline.
    /// A trailing `\r` is part of the content.
    pub content: Vec<u8>,
    /// True when the line is followed by `\ No newline at end of file`.
    pub no_eol: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Hunk {
    pub old_start: usize,
    pub old_len: usize,
    pub new_start: usize,
    pub new_len: usize,
    pub lines: Vec<HunkLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FilePatch {
    /// Path before the change; `None` for a new file.
    pub old_path: Option<String>,
    /// Path after the change; `None` for a deleted file.
    pub new_path: Option<String>,
    /// Object ids from the `index` line, possibly abbreviated.
    pub old_blob: Option<String>,
    pub new_blob: Option<String>,
    pub rename: bool,
    pub binary: bool,
    pub new_file: bool,
    pub deleted: bool,
    pub hunks: Vec<Hunk>,
}

impl FilePatch {
    /// The path of the file after the change, or before it for a deletion.
    pub fn path(&self) -> &str {
        self.new_path
            .as_deref()
            .or(self.old_path.as_deref())
            .unwrap_or("")
    }

    /// The same change in the opposite direction: applying it to the
    /// post-fix file gives the pre-fix file.
    pub fn reversed(&self) -> FilePatch {
        FilePatch {
            old_path: self.new_path.clone(),
            new_path: self.old_path.clone(),
            old_blob: self.new_blob.clone(),
            new_blob: self.old_blob.clone(),
            rename: self.rename,
            binary: self.binary,
            new_file: self.deleted,
            deleted: self.new_file,
            hunks: self
                .hunks
                .iter()
                .map(|hunk| Hunk {
                    old_start: hunk.new_start,
                    old_len: hunk.new_len,
                    new_start: hunk.old_start,
                    new_len: hunk.old_len,
                    lines: hunk
                        .lines
                        .iter()
                        .map(|line| HunkLine {
                            kind: match line.kind {
                                LineKind::Add => LineKind::Remove,
                                LineKind::Remove => LineKind::Add,
                                LineKind::Context => LineKind::Context,
                            },
                            content: line.content.clone(),
                            no_eol: line.no_eol,
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    /// Added lines in patch order.
    pub fn added(&self) -> impl Iterator<Item = &[u8]> {
        self.hunks
            .iter()
            .flat_map(|h| h.lines.iter())
            .filter(|l| l.kind == LineKind::Add)
            .map(|l| l.content.as_slice())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Patch {
    pub files: Vec<FilePatch>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for PatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "patch line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for PatchError {}

fn starts_with(line: &[u8], prefix: &str) -> bool {
    line.starts_with(prefix.as_bytes())
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn trim_cr(line: &[u8]) -> &[u8] {
    match line.last() {
        Some(b'\r') => &line[..line.len() - 1],
        _ => line,
    }
}

/// Undo git's C-style path quoting (`"a/caf\303\251.txt"`).
fn unquote(raw: &[u8]) -> Vec<u8> {
    if raw.len() < 2 || raw[0] != b'"' || raw[raw.len() - 1] != b'"' {
        return raw.to_vec();
    }
    let inner = &raw[1..raw.len() - 1];
    let mut out = Vec::with_capacity(inner.len());
    let mut i = 0;
    while i < inner.len() {
        let b = inner[i];
        if b != b'\\' || i + 1 >= inner.len() {
            out.push(b);
            i += 1;
            continue;
        }
        let next = inner[i + 1];
        match next {
            b'n' => out.push(b'\n'),
            b't' => out.push(b'\t'),
            b'r' => out.push(b'\r'),
            b'a' => out.push(7),
            b'b' => out.push(8),
            b'f' => out.push(12),
            b'v' => out.push(11),
            b'0'..=b'7' => {
                let mut value = 0u32;
                let mut used = 0;
                while used < 3 && i + 1 + used < inner.len() {
                    let d = inner[i + 1 + used];
                    if !(b'0'..=b'7').contains(&d) {
                        break;
                    }
                    value = value * 8 + u32::from(d - b'0');
                    used += 1;
                }
                out.push((value & 0xff) as u8);
                i += 1 + used;
                continue;
            }
            other => out.push(other),
        }
        i += 2;
    }
    out
}

/// Parse the path of a `---`/`+++` line. Returns `None` for `/dev/null`.
fn header_path(rest: &[u8], strip: &[u8]) -> Option<String> {
    let rest = trim_cr(rest);
    // Plain `diff -u` appends a tab and a timestamp.
    let rest = match rest.iter().position(|b| *b == b'\t') {
        Some(tab) if !rest.starts_with(b"\"") => &rest[..tab],
        _ => rest,
    };
    let mut end = rest.len();
    while end > 0 && rest[end - 1] == b' ' {
        end -= 1;
    }
    let unquoted = unquote(&rest[..end]);
    if unquoted == b"/dev/null" {
        return None;
    }
    let path = if unquoted.starts_with(strip) {
        &unquoted[strip.len()..]
    } else {
        &unquoted[..]
    };
    Some(lossy(path))
}

/// Split the remainder of a `diff --git` line into the two paths.
fn git_header_paths(rest: &[u8]) -> Option<(String, String)> {
    let rest = trim_cr(rest);
    if rest.starts_with(b"\"") {
        // Quoted first path: find its closing quote.
        let mut i = 1;
        while i < rest.len() {
            if rest[i] == b'\\' {
                i += 2;
                continue;
            }
            if rest[i] == b'"' {
                break;
            }
            i += 1;
        }
        if i >= rest.len() {
            return None;
        }
        let first = unquote(&rest[..=i]);
        let second = unquote(rest.get(i + 2..)?);
        let a = first.strip_prefix(b"a/").unwrap_or(&first);
        let b = second.strip_prefix(b"b/").unwrap_or(&second);
        return Some((lossy(a), lossy(b)));
    }
    // Unquoted: prefer the split where both names are equal.
    let mut candidates = Vec::new();
    let mut from = 0;
    while let Some(pos) = find(&rest[from..], b" b/") {
        candidates.push(from + pos);
        from += pos + 1;
    }
    if candidates.is_empty() {
        // The second path may be quoted.
        let pos = find(rest, b" \"")?;
        let first = &rest[..pos];
        let second = unquote(&rest[pos + 1..]);
        let a = first.strip_prefix(b"a/").unwrap_or(first);
        let b = second.strip_prefix(b"b/").unwrap_or(&second);
        return Some((lossy(a), lossy(b)));
    }
    let pick = candidates
        .iter()
        .copied()
        .find(|pos| {
            let a = rest[..*pos].strip_prefix(b"a/").unwrap_or(&rest[..*pos]);
            let b = &rest[*pos + 3..];
            a == b
        })
        .unwrap_or(candidates[0]);
    let a = rest[..pick].strip_prefix(b"a/").unwrap_or(&rest[..pick]);
    let b = &rest[pick + 3..];
    Some((lossy(a), lossy(b)))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_range(text: &[u8]) -> Option<(usize, usize)> {
    let text = std::str::from_utf8(text).ok()?;
    let mut parts = text.splitn(2, ',');
    let start = parts.next()?.parse().ok()?;
    let len = match parts.next() {
        Some(l) => l.parse().ok()?,
        None => 1,
    };
    Some((start, len))
}

/// Parse `@@ -a,b +c,d @@`.
fn parse_hunk_header(line: &[u8]) -> Option<Hunk> {
    let line = trim_cr(line);
    let rest = line.strip_prefix(b"@@ -")?;
    let space = rest.iter().position(|b| *b == b' ')?;
    let (old_start, old_len) = parse_range(&rest[..space])?;
    let rest = rest[space + 1..].strip_prefix(b"+")?;
    let end = rest.iter().position(|b| *b == b' ').unwrap_or(rest.len());
    let (new_start, new_len) = parse_range(&rest[..end])?;
    Some(Hunk {
        old_start,
        old_len,
        new_start,
        new_len,
        lines: Vec::new(),
    })
}

/// Parse a unified diff. Unknown text between file sections is ignored, so a
/// `git format-patch` mail or the output of `git show` can be passed as is.
pub fn parse(bytes: &[u8]) -> Result<Patch, PatchError> {
    let lines: Vec<&[u8]> = bytes.split(|b| *b == b'\n').collect();
    let mut patch = Patch::default();
    let mut current: Option<FilePatch> = None;
    let mut i = 0;

    fn flush(patch: &mut Patch, current: &mut Option<FilePatch>) {
        if let Some(file) = current.take() {
            if file.old_path.is_some() || file.new_path.is_some() {
                patch.files.push(file);
            }
        }
    }

    while i < lines.len() {
        let line = lines[i];
        if starts_with(line, "diff --git ") {
            flush(&mut patch, &mut current);
            let mut file = FilePatch::default();
            if let Some((a, b)) = git_header_paths(&line[11..]) {
                file.old_path = Some(a);
                file.new_path = Some(b);
            }
            i += 1;
            while i < lines.len() {
                let ext = trim_cr(lines[i]);
                if starts_with(ext, "new file mode") {
                    file.new_file = true;
                    file.old_path = None;
                } else if starts_with(ext, "deleted file mode") {
                    file.deleted = true;
                    file.new_path = None;
                } else if starts_with(ext, "rename from ") {
                    file.rename = true;
                    file.old_path = Some(lossy(&unquote(&ext[12..])));
                } else if starts_with(ext, "rename to ") {
                    file.rename = true;
                    file.new_path = Some(lossy(&unquote(&ext[10..])));
                } else if starts_with(ext, "copy from ") {
                    file.old_path = Some(lossy(&unquote(&ext[10..])));
                } else if starts_with(ext, "copy to ") {
                    file.new_path = Some(lossy(&unquote(&ext[8..])));
                } else if starts_with(ext, "index ") {
                    let ids = &ext[6..];
                    let ids = match ids.iter().position(|b| *b == b' ') {
                        Some(sp) => &ids[..sp],
                        None => ids,
                    };
                    if let Some(dots) = find(ids, b"..") {
                        let old = lossy(&ids[..dots]);
                        let new = lossy(&ids[dots + 2..]);
                        let zero = |s: &str| s.bytes().all(|b| b == b'0');
                        let hex =
                            |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit());
                        if hex(&old) && !zero(&old) {
                            file.old_blob = Some(old.to_ascii_lowercase());
                        }
                        if hex(&new) && !zero(&new) {
                            file.new_blob = Some(new.to_ascii_lowercase());
                        }
                    }
                } else if starts_with(ext, "old mode")
                    || starts_with(ext, "new mode")
                    || starts_with(ext, "similarity index")
                    || starts_with(ext, "dissimilarity index")
                {
                    // Recognized, nothing to record.
                } else {
                    break;
                }
                i += 1;
            }
            current = Some(file);
            continue;
        }
        if starts_with(line, "--- ") && i + 1 < lines.len() && starts_with(lines[i + 1], "+++ ") {
            let old = header_path(&line[4..], b"a/");
            let new = header_path(&lines[i + 1][4..], b"b/");
            let needs_new = match &current {
                None => true,
                Some(file) => !file.hunks.is_empty(),
            };
            if needs_new {
                flush(&mut patch, &mut current);
                current = Some(FilePatch::default());
            }
            let file = current.as_mut().expect("current file was just set");
            if old.is_none() {
                file.new_file = true;
            }
            if new.is_none() {
                file.deleted = true;
            }
            // `rename from/to` lines are authoritative when present.
            if !file.rename {
                file.old_path = old;
                file.new_path = new;
            }
            i += 2;
            continue;
        }
        if starts_with(line, "@@ -") {
            let mut hunk = parse_hunk_header(line).ok_or_else(|| PatchError {
                line: i + 1,
                message: "malformed hunk header".into(),
            })?;
            let file = current.as_mut().ok_or_else(|| PatchError {
                line: i + 1,
                message: "hunk without a file header".into(),
            })?;
            i += 1;
            let mut old_left = hunk.old_len;
            let mut new_left = hunk.new_len;
            while i < lines.len() && (old_left > 0 || new_left > 0) {
                let raw = lines[i];
                let (kind, content) = match raw.first() {
                    Some(b' ') => (LineKind::Context, &raw[1..]),
                    Some(b'+') => (LineKind::Add, &raw[1..]),
                    Some(b'-') => (LineKind::Remove, &raw[1..]),
                    Some(b'\\') => {
                        if let Some(last) = hunk.lines.last_mut() {
                            last.no_eol = true;
                        }
                        i += 1;
                        continue;
                    }
                    // Some tools strip the single space of an empty context line.
                    None | Some(b'\r') => (LineKind::Context, raw),
                    _ => break,
                };
                match kind {
                    LineKind::Context => {
                        if old_left == 0 || new_left == 0 {
                            break;
                        }
                        old_left -= 1;
                        new_left -= 1;
                    }
                    LineKind::Add => {
                        if new_left == 0 {
                            break;
                        }
                        new_left -= 1;
                    }
                    LineKind::Remove => {
                        if old_left == 0 {
                            break;
                        }
                        old_left -= 1;
                    }
                }
                hunk.lines.push(HunkLine {
                    kind,
                    content: content.to_vec(),
                    no_eol: false,
                });
                i += 1;
            }
            if i < lines.len() && starts_with(lines[i], "\\ ") {
                if let Some(last) = hunk.lines.last_mut() {
                    last.no_eol = true;
                }
                i += 1;
            }
            if old_left > 0 || new_left > 0 {
                return Err(PatchError {
                    line: i + 1,
                    message: "hunk is shorter than its header says".into(),
                });
            }
            file.hunks.push(hunk);
            continue;
        }
        if starts_with(line, "Binary files ") || starts_with(line, "GIT binary patch") {
            if let Some(file) = current.as_mut() {
                file.binary = true;
            }
        }
        i += 1;
    }
    flush(&mut patch, &mut current);
    Ok(patch)
}

/// Result of applying a file patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub content: Vec<u8>,
    /// False when context only matched after ignoring trailing whitespace and
    /// carriage returns. The content is then good for line comparison but its
    /// object id must not be treated as exact.
    pub exact: bool,
}

fn split_keep(pre: &[u8]) -> Vec<(&[u8], bool)> {
    let mut out = Vec::new();
    let mut start = 0;
    for (idx, byte) in pre.iter().enumerate() {
        if *byte == b'\n' {
            out.push((&pre[start..idx], true));
            start = idx + 1;
        }
    }
    if start < pre.len() {
        out.push((&pre[start..], false));
    }
    out
}

fn trim_trailing_ws(line: &[u8]) -> &[u8] {
    let mut end = line.len();
    while end > 0 && matches!(line[end - 1], b' ' | b'\t' | b'\r') {
        end -= 1;
    }
    &line[..end]
}

fn old_side_matches(pre: &[(&[u8], bool)], at: usize, old: &[&[u8]], loose: bool) -> bool {
    if at + old.len() > pre.len() {
        return false;
    }
    old.iter().enumerate().all(|(k, want)| {
        let have = pre[at + k].0;
        if loose {
            trim_trailing_ws(have) == trim_trailing_ws(want)
        } else {
            have == *want
        }
    })
}

/// Apply the hunks of `file` to the pre-fix content `pre`.
///
/// Each hunk is placed at its recorded position when the old side matches
/// there, otherwise at the nearest position where it does. Application fails
/// when a hunk matches nowhere; nothing is ever applied with fuzz.
pub fn apply(pre: &[u8], file: &FilePatch) -> Result<Applied, String> {
    if file.binary {
        return Err("binary patch".into());
    }
    let lines = split_keep(pre);
    let mut out: Vec<u8> = Vec::with_capacity(pre.len() + 256);
    let mut cursor = 0usize;
    let mut exact = true;
    for (index, hunk) in file.hunks.iter().enumerate() {
        let old: Vec<&[u8]> = hunk
            .lines
            .iter()
            .filter(|l| l.kind != LineKind::Add)
            .map(|l| l.content.as_slice())
            .collect();
        let expected = if hunk.old_len == 0 {
            hunk.old_start
        } else {
            hunk.old_start.saturating_sub(1)
        };
        let mut found = None;
        for loose in [false, true] {
            let max = lines.len().saturating_sub(old.len());
            let mut best: Option<usize> = None;
            for at in cursor..=max.max(cursor) {
                if at + old.len() > lines.len() {
                    break;
                }
                if old_side_matches(&lines, at, &old, loose) {
                    let better = match best {
                        None => true,
                        Some(b) => at.abs_diff(expected) < b.abs_diff(expected),
                    };
                    if better {
                        best = Some(at);
                    }
                    if at >= expected {
                        break;
                    }
                }
            }
            if let Some(at) = best {
                found = Some(at);
                if loose {
                    exact = false;
                }
                break;
            }
        }
        let at = found.ok_or_else(|| format!("hunk {} does not apply", index + 1))?;
        for (content, eol) in &lines[cursor..at] {
            out.extend_from_slice(content);
            if *eol {
                out.push(b'\n');
            }
        }
        let mut pos = at;
        for line in &hunk.lines {
            match line.kind {
                LineKind::Context => {
                    let (content, eol) = lines[pos];
                    out.extend_from_slice(content);
                    if eol {
                        out.push(b'\n');
                    }
                    pos += 1;
                }
                LineKind::Remove => pos += 1,
                LineKind::Add => {
                    out.extend_from_slice(&line.content);
                    if !line.no_eol {
                        out.push(b'\n');
                    }
                }
            }
        }
        cursor = pos;
    }
    for (content, eol) in &lines[cursor..] {
        out.extend_from_slice(content);
        if *eol {
            out.push(b'\n');
        }
    }
    Ok(Applied {
        content: out,
        exact,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIMPLE: &str = "\
diff --git a/src/dates.py b/src/dates.py
index 1111111..2222222 100644
--- a/src/dates.py
+++ b/src/dates.py
@@ -1,4 +1,5 @@
 def parse(text):
-    return int(text)
+    text = text.strip()
+    return int(text, 10)

 # end
";

    #[test]
    fn parses_git_diff() {
        let patch = parse(SIMPLE.as_bytes()).unwrap();
        assert_eq!(patch.files.len(), 1);
        let file = &patch.files[0];
        assert_eq!(file.path(), "src/dates.py");
        assert_eq!(file.old_blob.as_deref(), Some("1111111"));
        assert_eq!(file.new_blob.as_deref(), Some("2222222"));
        assert_eq!(file.hunks.len(), 1);
        let added: Vec<String> = file.added().map(lossy).collect();
        assert_eq!(
            added,
            vec!["    text = text.strip()", "    return int(text, 10)"]
        );
    }

    #[test]
    fn applies_exactly() {
        let patch = parse(SIMPLE.as_bytes()).unwrap();
        let pre = b"def parse(text):\n    return int(text)\n\n# end\n";
        let applied = apply(pre, &patch.files[0]).unwrap();
        assert!(applied.exact);
        assert_eq!(
            String::from_utf8(applied.content).unwrap(),
            "def parse(text):\n    text = text.strip()\n    return int(text, 10)\n\n# end\n"
        );
    }

    #[test]
    fn reversed_patch_undoes_the_change() {
        let patch = parse(SIMPLE.as_bytes()).unwrap();
        let pre = b"def parse(text):\n    return int(text)\n\n# end\n";
        let post = apply(pre, &patch.files[0]).unwrap();
        let back = apply(&post.content, &patch.files[0].reversed()).unwrap();
        assert!(back.exact);
        assert_eq!(back.content, pre);
        assert!(apply(pre, &patch.files[0].reversed()).is_err());
        assert_eq!(patch.files[0].reversed().reversed(), patch.files[0]);
    }

    #[test]
    fn applies_at_shifted_position() {
        let patch = parse(SIMPLE.as_bytes()).unwrap();
        let pre = b"# header\n# more\ndef parse(text):\n    return int(text)\n\n# end\n";
        let applied = apply(pre, &patch.files[0]).unwrap();
        assert!(applied
            .content
            .starts_with(b"# header\n# more\ndef parse(text):\n    text = text.strip()\n"));
    }

    #[test]
    fn refuses_when_context_is_missing() {
        let patch = parse(SIMPLE.as_bytes()).unwrap();
        assert!(apply(b"something else entirely\n", &patch.files[0]).is_err());
    }

    #[test]
    fn new_and_deleted_files() {
        let text = "\
diff --git a/new.txt b/new.txt
new file mode 100644
index 0000000..3b18e51
--- /dev/null
+++ b/new.txt
@@ -0,0 +1,2 @@
+hello
+world
diff --git a/old.txt b/old.txt
deleted file mode 100644
index 3b18e51..0000000
--- a/old.txt
+++ /dev/null
@@ -1 +0,0 @@
-bye
";
        let patch = parse(text.as_bytes()).unwrap();
        assert_eq!(patch.files.len(), 2);
        assert!(patch.files[0].new_file);
        assert_eq!(patch.files[0].old_path, None);
        assert_eq!(patch.files[0].new_path.as_deref(), Some("new.txt"));
        assert_eq!(patch.files[0].old_blob, None);
        assert!(patch.files[1].deleted);
        assert_eq!(patch.files[1].new_path, None);
        let applied = apply(b"", &patch.files[0]).unwrap();
        assert_eq!(applied.content, b"hello\nworld\n");
        let applied = apply(b"bye\n", &patch.files[1]).unwrap();
        assert_eq!(applied.content, b"");
    }

    #[test]
    fn rename_with_change() {
        let text = "\
diff --git a/old name.py b/new name.py
similarity index 80%
rename from old name.py
rename to new name.py
index aaaaaaa..bbbbbbb 100644
--- a/old name.py
+++ b/new name.py
@@ -1,2 +1,2 @@
 a = 1
-b = 2
+b = 3
";
        let patch = parse(text.as_bytes()).unwrap();
        let file = &patch.files[0];
        assert!(file.rename);
        assert_eq!(file.old_path.as_deref(), Some("old name.py"));
        assert_eq!(file.new_path.as_deref(), Some("new name.py"));
    }

    #[test]
    fn no_newline_marker_is_respected() {
        let text = "\
--- a/f.txt
+++ b/f.txt
@@ -1,2 +1,2 @@
 one
-two
\\ No newline at end of file
+three
\\ No newline at end of file
";
        let patch = parse(text.as_bytes()).unwrap();
        let applied = apply(b"one\ntwo", &patch.files[0]).unwrap();
        assert_eq!(applied.content, b"one\nthree");
    }

    #[test]
    fn crlf_content_is_preserved() {
        let text = "--- a/f.txt\r\n+++ b/f.txt\r\n@@ -1,2 +1,2 @@\n one\r\n-two\r\n+three\r\n";
        let patch = parse(text.as_bytes()).unwrap();
        assert_eq!(patch.files[0].path(), "f.txt");
        let applied = apply(b"one\r\ntwo\r\n", &patch.files[0]).unwrap();
        assert!(applied.exact);
        assert_eq!(applied.content, b"one\r\nthree\r\n");
    }

    #[test]
    fn loose_match_is_flagged_inexact() {
        let patch = parse(SIMPLE.as_bytes()).unwrap();
        let pre = b"def parse(text):\r\n    return int(text)\r\n\r\n# end\r\n";
        let applied = apply(pre, &patch.files[0]).unwrap();
        assert!(!applied.exact);
    }

    #[test]
    fn quoted_paths_and_mail_preamble() {
        let text = "\
From 1234 Mon Sep 17 00:00:00 2001
Subject: [PATCH] fix

---
 file | 2 +-
diff --git \"a/caf\\303\\251.txt\" \"b/caf\\303\\251.txt\"
index 1111111..2222222 100644
--- \"a/caf\\303\\251.txt\"
+++ \"b/caf\\303\\251.txt\"
@@ -1 +1 @@
-a
+b
--
2.43.0
";
        let patch = parse(text.as_bytes()).unwrap();
        assert_eq!(patch.files.len(), 1);
        assert_eq!(patch.files[0].path(), "café.txt");
    }

    #[test]
    fn binary_stub_is_recorded() {
        let text = "\
diff --git a/logo.png b/logo.png
index 1111111..2222222 100644
Binary files a/logo.png and b/logo.png differ
";
        let patch = parse(text.as_bytes()).unwrap();
        assert!(patch.files[0].binary);
        assert!(apply(b"", &patch.files[0]).is_err());
    }

    #[test]
    fn plain_diff_with_timestamps() {
        let text = "--- old/a.c\t2024-01-01 00:00:00\n+++ new/a.c\t2024-01-02 00:00:00\n@@ -1 +1 @@\n-x\n+y\n";
        let patch = parse(text.as_bytes()).unwrap();
        assert_eq!(patch.files[0].old_path.as_deref(), Some("old/a.c"));
        assert_eq!(patch.files[0].new_path.as_deref(), Some("new/a.c"));
    }

    #[test]
    fn truncated_hunk_is_an_error() {
        let text = "--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@\n one\n";
        assert!(parse(text.as_bytes()).is_err());
    }
}
